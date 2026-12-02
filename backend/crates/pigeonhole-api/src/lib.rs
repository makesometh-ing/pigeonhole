//! HTTP routes and middleware for pigeonhole.
//!
//! [`router`] builds the health routes and applies the common HTTP middleware.

mod error;
mod health;
mod middleware;

use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use sea_orm::DatabaseConnection;
use serde::Serialize;

/// Builds the service router with the Postgres connection pool used by readiness checks.
///
/// # Examples
///
/// ```
/// let db = sea_orm::DatabaseConnection::default();
/// let app = pigeonhole_api::router(db);
/// ```
pub fn router(db: DatabaseConnection) -> Router {
    let routes = Router::new()
        .route("/api/health", get(health::live))
        .route("/api/health/ready", get(health::ready))
        .fallback(|| async { error::ApiError::not_found() })
        .method_not_allowed_fallback(|| async { error::ApiError::method_not_allowed() })
        .with_state(db);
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
