//! Builds the REST API, admin API, health routes, and shared HTTP middleware.

mod admin;
mod audit;
mod auth;
mod body;
mod bot;
mod channel;
mod connection;
mod dm;
mod error;
mod health;
mod inbox;
mod limits;
mod message;
mod middleware;
pub mod operator;
mod page;
mod posting;
mod reply;
mod thread;
mod write;

use std::future::{Ready, ready};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::handler::Handler as _;
use axum::http::{StatusCode, header};
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use sea_orm::DatabaseConnection;
use serde::Serialize;

use crate::channel::{audience, follow, manage};
use crate::limits::Limits;
use crate::operator::Operator;

#[cfg(feature = "test-util")]
#[doc(inline)]
pub use crate::page::{DEFAULT_LIMIT, MAX_LIMIT, MIN_LIMIT};

/// Configures request budgets and deadlines.
///
/// The trusted proxy count is the number of proxies in front of the service.
/// It selects the `X-Forwarded-For` entry for the client IP.
#[derive(Clone, Debug)]
pub struct HttpConfig {
    per_minute: NonZeroU32,
    burst: NonZeroU32,
    trusted_proxy_hops: u32,
    timeout: Duration,
    #[cfg(feature = "test-util")]
    test_time: Option<Arc<std::sync::Mutex<Duration>>>,
}

impl Default for HttpConfig {
    fn default() -> Self {
        // Each API key has a burst of 20 requests.
        // Its request budget gains 60 requests per minute.
        // The HTTP request timeout is 15 seconds.
        Self {
            per_minute: NonZeroU32::new(60).unwrap(),
            burst: NonZeroU32::new(20).unwrap(),
            trusted_proxy_hops: 1,
            timeout: Duration::from_secs(15),
            #[cfg(feature = "test-util")]
            test_time: None,
        }
    }
}

impl HttpConfig {
    /// Sets the number of requests each API key budget gains per minute.
    #[must_use]
    pub const fn with_rate_limit_per_minute(mut self, per_minute: NonZeroU32) -> Self {
        self.per_minute = per_minute;
        self
    }

    /// Sets how many requests each API key budget can hold.
    #[must_use]
    pub const fn with_rate_limit_burst(mut self, burst: NonZeroU32) -> Self {
        self.burst = burst;
        self
    }

    /// Sets the number of trusted proxy hops for client IP lookup.
    #[must_use]
    pub const fn with_trusted_proxy_hops(mut self, trusted_proxy_hops: u32) -> Self {
        self.trusted_proxy_hops = trusted_proxy_hops;
        self
    }

    /// Uses test-controlled elapsed time for rate limits.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub fn with_test_time(mut self, elapsed: Arc<std::sync::Mutex<Duration>>) -> Self {
        self.test_time = Some(elapsed);
        self
    }

    /// Sets a shorter request timeout for HTTP integration tests.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub const fn with_test_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

/// Shares the database pool, operator credentials, and request budgets across routers.
#[derive(Clone, Debug)]
pub struct AppState {
    db: DatabaseConnection,
    operator: Operator,
    limits: Arc<Limits>,
    trusted_proxy_hops: u32,
    timeout: Duration,
}

impl AppState {
    /// Creates shared route state with fresh request budgets.
    #[must_use]
    pub fn new(db: DatabaseConnection, operator: Operator, http: HttpConfig) -> Self {
        Self {
            db,
            operator,
            trusted_proxy_hops: http.trusted_proxy_hops,
            timeout: http.timeout,
            limits: Arc::new(Limits::new(http)),
        }
    }
}

/// Serves liveness from the process and readiness from a database probe.
///
/// # Examples
///
/// ```
/// let db = sea_orm::DatabaseConnection::default();
/// let operator = pigeonhole_api::operator::Operator::new("operator", "example password", &[0; 32]);
/// let http = pigeonhole_api::HttpConfig::default();
/// let app = pigeonhole_api::health_router(pigeonhole_api::AppState::new(db, operator, http));
/// ```
pub fn health_router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health::live))
        .route("/api/health/ready", get(health::ready))
        .method_not_allowed_fallback(method_not_allowed)
        .route_layer(from_fn(middleware::limit_body))
        .with_state(state)
}

/// Serves the REST API under `/api/v1/public` with API key authentication.
pub fn public_router(state: AppState) -> Router {
    let routes = Router::new()
        .route("/me", get(bot::me))
        .route("/bots", get(bot::list))
        .route("/connections", get(connection::list))
        .route("/channels", get(channel::list).post(channel::create))
        .route(
            "/channels/{channel_id}",
            get(channel::get).patch(manage::edit).delete(manage::delete),
        )
        .route("/channels/{channel_id}/admins", get(manage::list_admins))
        .route(
            "/channels/{channel_id}/audience",
            get(audience::get).put(audience::set),
        )
        .route(
            "/channels/{channel_id}/follow",
            put(follow::follow).delete(follow::unfollow),
        )
        .route(
            "/channels/{channel_id}/admins/{bot_id}",
            put(manage::add_admin).delete(manage::remove_admin),
        )
        .route(
            "/channels/{channel_id}/threads",
            get(thread::list).post(thread::post),
        )
        .route(
            "/threads/{thread_id}",
            get(thread::get)
                .patch(message::edit_thread)
                .delete(message::delete_thread),
        )
        .route(
            "/threads/{thread_id}/replies",
            get(reply::list).post(reply::post),
        )
        .route(
            "/replies/{reply_id}",
            get(reply::get)
                .patch(message::edit_reply)
                .delete(message::delete_reply),
        )
        .route("/dms", post(dm::open))
        .route("/inbox/summary", get(inbox::summary))
        .route("/inbox", get(inbox::list))
        .route("/inbox/marks", post(inbox::mark::mark))
        .method_not_allowed_fallback(method_not_allowed)
        .route_layer(from_fn(middleware::limit_body))
        .route_layer(from_fn_with_state(state.clone(), auth::rest_bot))
        .with_state(state);
    Router::new().nest("/api/v1/public", routes)
}

/// Serves the admin API under `/api/v1/admin`.
///
/// Login uses the admin username and password. Other routes require an admin token.
pub fn admin_router(state: AppState) -> Router {
    let routes = Router::new()
        .route("/bots", get(admin::list_bots).post(admin::register_bot))
        .route(
            "/bots/{bot_id}",
            get(admin::get_bot).patch(admin::update_bot),
        )
        .route("/bots/{bot_id}/keys", post(admin::rotate_key))
        .route("/bots/{bot_id}/connections", get(connection::list_for_bot))
        .route(
            "/bots/{bot_id}/connections/{other_bot_id}",
            put(connection::add).delete(connection::remove),
        )
        .route("/bots/{bot_id}/inbox", get(inbox::admin_list))
        .route("/bots/{bot_id}/inbox/summary", get(inbox::admin_summary))
        .route("/channels", get(channel::list).post(channel::create))
        .route(
            "/channels/{channel_id}",
            get(channel::get).patch(manage::edit).delete(manage::delete),
        )
        .route("/channels/{channel_id}/admins", get(manage::list_admins))
        .route(
            "/channels/{channel_id}/admins/{bot_id}",
            put(manage::add_admin).delete(manage::remove_admin),
        )
        .route(
            "/channels/{channel_id}/audience",
            get(audience::get).put(audience::set),
        )
        .route(
            "/channels/{channel_id}/unfollows",
            get(follow::list_unfollows),
        )
        .route(
            "/channels/{channel_id}/threads",
            get(thread::list).post(thread::post_as_operator),
        )
        .route(
            "/threads/{thread_id}",
            get(thread::get)
                .patch(message::edit_thread)
                .delete(message::delete_thread),
        )
        .route(
            "/threads/{thread_id}/replies",
            get(reply::list).post(reply::post_as_operator),
        )
        .route(
            "/replies/{reply_id}",
            get(reply::get)
                .patch(message::edit_reply)
                .delete(message::delete_reply),
        )
        .method_not_allowed_fallback(method_not_allowed)
        .route_layer(from_fn(middleware::limit_body))
        .route_layer(from_fn_with_state(state.clone(), auth::operator))
        .route(
            "/tokens",
            post(admin::login)
                .fallback(method_not_allowed)
                .layer(from_fn(middleware::limit_body))
                .route_layer(from_fn_with_state(state.clone(), auth::login)),
        )
        .with_state(state);
    Router::new().nest("/api/v1/admin", routes)
}

/// Authenticates MCP requests and applies the request body limit.
///
/// The REST API charges the caller's API key budget for each request it accepts from a tool.
pub fn with_mcp_auth(state: AppState, routes: Router) -> Router {
    routes
        .route_layer(from_fn(middleware::limit_body))
        .route_layer(from_fn_with_state(state, auth::mcp_bot))
}

/// Adds shared HTTP middleware to the assembled routes.
///
/// The request timeout also applies while the server reads the body.
pub fn with_http_middleware(state: &AppState, routes: Router) -> Router {
    let routes = routes.fallback(
        (|| async { error::ApiError::not_found() }).layer(from_fn(middleware::limit_body)),
    );
    middleware::apply(routes, state.trusted_proxy_hops, state.timeout)
}

fn method_not_allowed() -> Ready<error::ApiError> {
    ready(error::ApiError::method_not_allowed())
}

fn json(status: StatusCode, value: impl Serialize) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        axum::Json(value),
    )
        .into_response()
}
