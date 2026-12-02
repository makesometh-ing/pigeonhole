//! HTTP routes and middleware for pigeonhole.
//!
//! The REST API, admin API, and health endpoints are built as separate routers.

mod admin;
mod auth;
mod body;
mod bot;
mod channel;
mod connection;
mod dm;
mod error;
mod health;
mod inbox;
mod message;
mod middleware;
pub mod operator;
mod page;
mod posting;
mod reply;
mod thread;

use axum::Router;
use axum::http::{StatusCode, header};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use sea_orm::DatabaseConnection;
use serde::Serialize;

use crate::operator::Operator;

/// Holds the Postgres connection pool and operator credentials for the HTTP routes.
#[derive(Clone, Debug)]
pub struct AppState {
    db: DatabaseConnection,
    operator: Operator,
}

impl AppState {
    /// Creates the state for the HTTP routes.
    #[must_use]
    pub const fn new(db: DatabaseConnection, operator: Operator) -> Self {
        Self { db, operator }
    }
}

/// Builds the liveness and readiness routes.
///
/// # Examples
///
/// ```
/// let db = sea_orm::DatabaseConnection::default();
/// let operator = pigeonhole_api::operator::Operator::new("operator", "example password", &[0; 32]);
/// let app = pigeonhole_api::health_router(pigeonhole_api::AppState::new(db, operator));
/// ```
pub fn health_router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health::live))
        .route("/api/health/ready", get(health::ready))
        .with_state(state)
}

/// Builds the REST API routes with Bearer authentication.
pub fn public_router(state: AppState) -> Router {
    let routes = Router::new()
        .route("/me", get(bot::me))
        .route("/bots", get(bot::list))
        .route("/connections", get(connection::list))
        .route("/channels", get(channel::list).post(channel::create))
        .route("/channels/{channel_id}", get(channel::get))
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
        .with_state(state.clone());
    Router::new().nest("/api/v1/public", with_bot_auth(state, routes))
}

/// Builds the admin API routes. Every route except `/tokens` requires an admin token.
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
        .route_layer(from_fn_with_state(state.clone(), auth::operator))
        .route("/tokens", post(admin::login))
        .with_state(state);
    Router::new().nest("/api/v1/admin", routes)
}

/// Applies API key authentication to the routes in a router.
pub fn with_bot_auth(state: AppState, routes: Router) -> Router {
    routes.route_layer(from_fn_with_state(state, auth::bot))
}

/// Applies request ids, request logging, body limits, and JSON fallbacks.
pub fn with_http_middleware(routes: Router) -> Router {
    let routes = routes
        .fallback(|| async { error::ApiError::not_found() })
        .method_not_allowed_fallback(|| async { error::ApiError::method_not_allowed() });
    middleware::apply(routes)
}

fn json(status: StatusCode, value: impl Serialize) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        axum::Json(value),
    )
        .into_response()
}
