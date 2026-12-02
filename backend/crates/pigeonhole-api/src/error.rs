//! JSON error responses for the HTTP routes.

use std::backtrace::Backtrace as ErrorTrace;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
#[error("{message}")]
pub(crate) struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
    _trace: ErrorTrace,
}

#[derive(Serialize)]
struct ErrorBody {
    error: ErrorFields,
}

#[derive(Serialize)]
struct ErrorFields {
    code: &'static str,
    message: &'static str,
    details: (),
}

impl ApiError {
    pub(crate) fn bad_body() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "Could not read the request body.",
        )
    }

    pub(crate) fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "Route not found.")
    }

    pub(crate) fn method_not_allowed() -> Self {
        Self::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "bad_request",
            "Method not allowed for this route.",
        )
    }

    pub(crate) fn payload_too_large() -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "Request body exceeds 64 KiB.",
        )
    }

    fn new(status: StatusCode, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message,
            _trace: ErrorTrace::capture(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        super::json(
            self.status,
            ErrorBody {
                error: ErrorFields {
                    code: self.code,
                    message: self.message,
                    details: (),
                },
            },
        )
    }
}
