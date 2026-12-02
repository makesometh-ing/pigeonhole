//! HTTP routes and middleware for pigeonhole.
//!
//! [`health_router`] builds the liveness and readiness routes.

mod error;
mod health;
mod middleware;

use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use sea_orm::DatabaseConnection;
use serde::Serialize;

/// Holds the Postgres connection pool used by the HTTP routes.
#[derive(Clone, Debug)]
pub struct AppState {
    db: DatabaseConnection,
}

impl AppState {
    /// Creates the state for the HTTP routes.
    #[must_use]
    pub const fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }
}

/// Builds the liveness and readiness routes.
///
/// # Examples
///
/// ```
/// let db = sea_orm::DatabaseConnection::default();
/// let app = pigeonhole_api::health_router(pigeonhole_api::AppState::new(db));
/// ```
pub fn health_router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health::live))
        .route("/api/health/ready", get(health::ready))
        .with_state(state)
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
