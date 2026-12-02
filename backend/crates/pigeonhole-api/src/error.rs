use std::backtrace::Backtrace as ErrorTrace;
use std::borrow::Cow;
use std::error::Error as _;
use std::fmt::Display;
use std::num::NonZeroU16;

use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use pigeonhole_domain::ChannelId;
use serde::Serialize;
use thiserror::Error;
use tower_http::request_id::RequestId;
use tracing::error;

#[derive(Debug, Error)]
#[error("{message}")]
pub(crate) struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: Cow<'static, str>,
    details: Option<Vec<FieldError>>,
    retry_after: Option<NonZeroU16>,
    _trace: ErrorTrace,
}

#[derive(Serialize)]
struct ErrorBody {
    error: ErrorFields,
}

#[derive(Serialize)]
struct ErrorFields {
    code: &'static str,
    message: Cow<'static, str>,
    details: Option<Vec<FieldError>>,
}

#[derive(Debug, Serialize)]
pub(crate) struct FieldError {
    pub(crate) field: String,
    pub(crate) problem: Cow<'static, str>,
}

impl ApiError {
    pub(crate) fn bad_body() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "Could not read the request body.",
        )
    }

    pub(crate) fn bad_query() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "Could not read the query string.",
        )
    }

    pub(crate) fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "Route not found.")
    }

    pub(crate) fn channel_not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "Channel not found.")
    }

    pub(crate) fn channel_admin_required() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "The caller must be a channel admin.",
        )
    }

    pub(crate) fn direct_channel() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "direct_channel",
            "The channel must be a forum channel.",
        )
    }

    pub(crate) fn last_admin(id: ChannelId) -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "last_admin",
            format!("Channel {id} must have at least one channel admin."),
        )
    }

    pub(crate) fn channel_admin_not_found() -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "Channel admin not found.",
        )
    }

    pub(crate) fn thread_not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "Thread not found.")
    }

    pub(crate) fn reply_not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "Reply not found.")
    }

    pub(crate) fn is_not_found(&self) -> bool {
        self.status == StatusCode::NOT_FOUND
    }

    pub(crate) fn forbidden(message: &'static str) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    pub(crate) fn revision_conflict() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "conflict",
            "The expected revision does not match the current revision.",
        )
    }

    pub(crate) fn bot_not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "Bot not found.")
    }

    pub(crate) fn not_connected() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "not_connected",
            "The two bots must be connected.",
        )
    }

    pub(crate) fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Credentials are missing or invalid.",
        )
    }

    pub(crate) fn rate_limited(retry_after: NonZeroU16) -> Self {
        let mut error = Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Rate limit exceeded.",
        );
        error.retry_after = Some(retry_after);
        error
    }

    pub(crate) fn request_timeout() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "request_timeout",
            "Request timed out.",
        )
    }

    pub(crate) fn validation(details: Vec<FieldError>) -> Self {
        let mut error = Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
            "Request fields are invalid.",
        );
        error.details = Some(details);
        error
    }

    pub(crate) fn invalid_field(field: &str, problem: &'static str) -> Self {
        Self::validation(vec![FieldError {
            field: field.to_owned(),
            problem: problem.into(),
        }])
    }

    pub(crate) fn internal(request_id: &RequestId, error: impl Display) -> Self {
        let id = request_id.header_value().to_str().unwrap_or("unknown");
        error!(name: "http.request.internal", {
            event.name = "http.request.internal",
            error.message = %error,
            request.id = id,
        }, "Request failed.");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            format!("Internal server error. Request id: {id}."),
        )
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

    fn new(status: StatusCode, code: &'static str, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            details: None,
            retry_after: None,
            _trace: ErrorTrace::capture(),
        }
    }
}

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        let JsonRejection::JsonDataError(error) = rejection else {
            return Self::bad_body();
        };
        let field = std::iter::successors(error.source(), |&source| source.source())
            .find_map(|source| {
                source.downcast_ref::<serde_path_to_error::Error<serde_json::Error>>()
            })
            .map_or_else(|| "body".to_owned(), json_field);
        Self::validation(vec![FieldError {
            field,
            problem: "Does not match the request schema.".into(),
        }])
    }
}

fn json_field(error: &serde_path_to_error::Error<serde_json::Error>) -> String {
    let path = error.path();
    // For a missing field, the path ends at the containing object.
    // Read the field name from the error message.
    let message = error.inner().to_string();
    let missing = message
        .strip_prefix("missing field `")
        .and_then(|message| message.split_once('`'))
        .map(|(field, _)| field);
    match (path.iter().next(), missing) {
        (None, Some(field)) => field.to_owned(),
        (Some(_), Some(field)) => format!("{path}.{field}"),
        (None, None) => "body".to_owned(),
        (Some(_), None) => path.to_string(),
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = super::json(
            self.status,
            ErrorBody {
                error: ErrorFields {
                    code: self.code,
                    message: self.message,
                    details: self.details,
                },
            },
        );
        if self.status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        if let Some(seconds) = self.retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(seconds.get()));
        }
        response
    }
}
