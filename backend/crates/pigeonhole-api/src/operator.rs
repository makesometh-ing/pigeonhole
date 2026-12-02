//! Checks the admin username and password and issues admin tokens.

use std::fmt;
use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, TimeDelta, Utc};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const TOKEN_PREFIX: &str = "pha_";
const TOKEN_LIFETIME: TimeDelta = TimeDelta::hours(12);

/// Checks the operator's credentials and issues and verifies admin tokens.
#[derive(Clone)]
pub struct Operator(Arc<Credentials>);

struct Credentials {
    username: Box<str>,
    username_hash: [u8; 32],
    password: [u8; 32],
    signer: Hmac<Sha256>,
}

impl Operator {
    /// Prepares the credentials used to check logins and sign admin tokens.
    #[must_use]
    #[expect(
        clippy::missing_panics_doc,
        reason = "HMAC accepts keys of any length."
    )]
    pub fn new(username: &str, password: &str, secret: &[u8]) -> Self {
        Self(Arc::new(Credentials {
            username: username.into(),
            username_hash: Sha256::digest(username).into(),
            password: Sha256::digest(password).into(),
            signer: Hmac::new_from_slice(secret).expect("HMAC-SHA256 accepts keys of any length"),
        }))
    }

    pub(crate) fn username(&self) -> &str {
        &self.0.username
    }

    pub(crate) fn matches(&self, username: &str, password: &str) -> bool {
        let username = Sha256::digest(username);
        let password = Sha256::digest(password);
        bool::from(self.0.username_hash.ct_eq(&username) & self.0.password.ct_eq(&password))
    }

    pub(crate) fn issue_token(&self, now: DateTime<Utc>) -> (String, DateTime<Utc>) {
        let expiry = (now + TOKEN_LIFETIME).timestamp();
        let expiry_time =
            DateTime::from_timestamp(expiry, 0).expect("Expiry is within 12 hours of current time");
        let payload = URL_SAFE_NO_PAD.encode(expiry.to_string());
        let signed = format!("{TOKEN_PREFIX}{payload}");
        let mut mac = self.0.signer.clone();
        mac.update(signed.as_bytes());
        let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        (format!("{signed}.{signature}"), expiry_time)
    }

    pub(crate) fn accepts(&self, token: &str, now: DateTime<Utc>) -> bool {
        let Some((signed, signature)) = token.split_once('.') else {
            return false;
        };
        let Some(payload) = signed.strip_prefix(TOKEN_PREFIX) else {
            return false;
        };
        let Ok(signature) = URL_SAFE_NO_PAD.decode(signature) else {
            return false;
        };
        let mut mac = self.0.signer.clone();
        mac.update(signed.as_bytes());
        if mac.verify_slice(&signature).is_err() {
            return false;
        }

        URL_SAFE_NO_PAD
            .decode(payload)
            .ok()
            .and_then(|bytes| str::from_utf8(&bytes).ok()?.parse::<i64>().ok())
            .is_some_and(|expiry| expiry > now.timestamp())
    }
}

impl fmt::Debug for Operator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Operator").finish_non_exhaustive()
    }
}
