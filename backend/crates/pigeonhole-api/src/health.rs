use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use sea_orm::ConnectionTrait;
use serde::Serialize;
use tokio::time::timeout;
use tracing::warn;

use crate::AppState;

// The readiness check waits up to 2 seconds for the database.
// The default HTTP request timeout is 15 seconds.
// If the database probe times out, this route returns 503.
const READY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Ok,
    Unavailable,
}

#[derive(Serialize)]
struct Health {
    status: Status,
    version: &'static str,
    database: Option<Status>,
}

pub(crate) async fn live() -> Response {
    super::json(
        StatusCode::OK,
        Health {
            status: Status::Ok,
            version: env!("CARGO_PKG_VERSION"),
            database: None,
        },
    )
}

pub(crate) async fn ready(State(state): State<AppState>) -> Response {
    let failure = match timeout(READY_TIMEOUT, state.db.execute_unprepared("SELECT 1")).await {
        Ok(Ok(_)) => None,
        Ok(Err(error)) => Some(error.to_string()),
        Err(_) => Some("timeout".to_owned()),
    };
    let (http_status, status) = if let Some(message) = failure {
        warn!(name: "health.ready.failed", {
            event.name = "health.ready.failed",
            error.message = %message,
        }, "Readiness check failed.");
        (StatusCode::SERVICE_UNAVAILABLE, Status::Unavailable)
    } else {
        (StatusCode::OK, Status::Ok)
    };

    super::json(
        http_status,
        Health {
            status,
            version: env!("CARGO_PKG_VERSION"),
            database: Some(status),
        },
    )
}
