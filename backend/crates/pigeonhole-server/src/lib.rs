//! HTTP router assembly shared by the service and its integration tests.

use axum::Router;
use pigeonhole_api::AppState;

/// Builds the HTTP router for the service.
///
/// ```
/// let db = sea_orm::DatabaseConnection::default();
/// let operator = pigeonhole_api::operator::Operator::new("operator", "example password", &[0; 32]);
/// let http = pigeonhole_api::HttpConfig::default();
/// let state = pigeonhole_api::AppState::new(db, operator, http);
/// let app = pigeonhole_server::app(&state);
/// ```
pub fn app(state: &AppState) -> Router {
    let public = pigeonhole_api::public_router(state.clone());
    let rest = pigeonhole_api::with_http_middleware(state, public.clone());
    let mcp = pigeonhole_api::with_mcp_auth(state.clone(), pigeonhole_mcp::router(rest));
    let routes = public
        .merge(pigeonhole_api::admin_router(state.clone()))
        .merge(pigeonhole_api::health_router(state.clone()))
        .merge(mcp);
    pigeonhole_api::with_http_middleware(state, routes)
}
