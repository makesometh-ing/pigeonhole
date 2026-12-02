//! Request budgets shared by the HTTP routers.

use std::collections::HashMap;
use std::hash::Hash;
use std::net::{IpAddr, Ipv6Addr};
use std::num::{NonZeroU16, NonZeroU32};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::HttpConfig;
use crate::error::ApiError;

const MINUTE: Duration = Duration::from_secs(60);
// Requests per minute and burst of each client IP budget (spec section 7).
const IP_LIMIT: NonZeroU32 = NonZeroU32::new(30).unwrap();

#[derive(Debug)]
pub(crate) struct Limits {
    keys: Limiter<Uuid>,
    ips: Limiter<IpAddr>,
    start: Instant,
    #[cfg(feature = "test-util")]
    test_time: Option<std::sync::Arc<Mutex<Duration>>>,
}

impl Limits {
    pub(crate) fn new(config: HttpConfig) -> Self {
        Self {
            keys: Limiter::new(config.per_minute, config.burst),
            ips: Limiter::new(IP_LIMIT, IP_LIMIT),
            start: Instant::now(),
            #[cfg(feature = "test-util")]
            test_time: config.test_time,
        }
    }

    pub(crate) fn check_key(&self, key_id: Uuid) -> Result<(), ApiError> {
        self.keys.check(key_id, || self.elapsed())
    }

    pub(crate) fn check_ip(&self, ip: IpAddr) -> Result<(), ApiError> {
        let address = match ip.to_canonical() {
            IpAddr::V4(address) => IpAddr::V4(address),
            IpAddr::V6(address) => {
                let [a, b, c, d, ..] = address.segments();
                IpAddr::V6(Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0))
            }
        };
        self.ips.check(address, || self.elapsed())
    }

    fn elapsed(&self) -> Duration {
        #[cfg(feature = "test-util")]
        if let Some(time) = &self.test_time {
            return *time.lock().expect("Could not read the test clock");
        }
        self.start.elapsed()
    }
}

#[derive(Debug)]
struct Limiter<K> {
    per_minute: u128,
    capacity: u128,
    state: Mutex<Buckets<K>>,
}

#[derive(Debug)]
struct Buckets<K> {
    spent_until: HashMap<K, u128>,
    last_cleanup: Duration,
}

impl<K: Eq + Hash> Limiter<K> {
    fn new(per_minute: NonZeroU32, burst: NonZeroU32) -> Self {
        Self {
            per_minute: u128::from(per_minute.get()),
            capacity: MINUTE.as_nanos() * u128::from(burst.get()),
            state: Mutex::new(Buckets {
                spent_until: HashMap::new(),
                last_cleanup: Duration::ZERO,
            }),
        }
    }

    fn check(&self, key: K, elapsed: impl FnOnce() -> Duration) -> Result<(), ApiError> {
        let mut state = self
            .state
            .lock()
            .expect("Could not lock the request budgets");
        let elapsed = elapsed();
        // Each nanosecond adds `per_minute` units to a budget. One request costs `MINUTE.as_nanos()` units.
        let now = elapsed.as_nanos() * self.per_minute;
        if elapsed.saturating_sub(state.last_cleanup) >= MINUTE {
            state.spent_until.retain(|_, until| *until > now);
            state.last_cleanup = elapsed;
        }

        let until = state.spent_until.entry(key).or_insert(now);
        let next = (*until).max(now) + MINUTE.as_nanos();
        let available_until = now + self.capacity;
        if next > available_until {
            let units_per_second = Duration::from_secs(1).as_nanos() * self.per_minute;
            let seconds = (next - available_until).div_ceil(units_per_second);
            let retry_after = u16::try_from(seconds)
                .ok()
                .and_then(NonZeroU16::new)
                .expect("A request budget gains one request in at most 60 seconds");
            return Err(ApiError::rate_limited(retry_after));
        }
        *until = next;
        Ok(())
    }
}
