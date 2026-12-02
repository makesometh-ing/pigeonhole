//! Liveness and readiness endpoints.

use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use sea_orm::{ConnectionTrait, DatabaseConnection};
use serde::Serialize;
use tokio::time::timeout;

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

pub(crate) async fn ready(State(db): State<DatabaseConnection>) -> Response {
    let (http_status, status) =
        match timeout(READY_TIMEOUT, db.execute_unprepared("SELECT 1")).await {
            Ok(Ok(_)) => (StatusCode::OK, Status::Ok),
            Ok(Err(_)) | Err(_) => (StatusCode::SERVICE_UNAVAILABLE, Status::Unavailable),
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
