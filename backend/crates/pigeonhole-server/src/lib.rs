//! HTTP router assembly shared by the service and its integration tests.

use axum::Router;
use pigeonhole_api::AppState;

/// Builds the HTTP router for the service.
///
/// ```
/// let state = pigeonhole_api::AppState::new(sea_orm::DatabaseConnection::default());
/// let app = pigeonhole_server::app(state);
/// ```
pub fn app(state: AppState) -> Router {
    pigeonhole_api::with_http_middleware(pigeonhole_api::health_router(state))
}
