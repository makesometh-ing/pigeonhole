//! Assembles the HTTP router used by the service and its integration tests.

use axum::Router;
use pigeonhole_api::AppState;

/// Combines the HTTP routes under one router with shared request budgets.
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
    // MCP tools call this REST router directly.
    // The HTTP middleware supplies the request id required by the REST API.
    let rest = pigeonhole_api::with_http_middleware(state, public.clone());
    let mcp = pigeonhole_api::with_mcp_auth(state.clone(), pigeonhole_mcp::router(rest));
    let routes = public
        .merge(pigeonhole_api::admin_router(state.clone()))
        .merge(pigeonhole_api::health_router(state.clone()))
        .merge(mcp);
    pigeonhole_api::with_http_middleware(state, routes)
}
