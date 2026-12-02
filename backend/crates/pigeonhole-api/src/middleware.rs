//! Request ids, HTTP logging, and request body limits.

use std::error::Error as _;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{MatchedPath, Request};
use axum::http::HeaderName;
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::LengthLimitError;
use tower::ServiceBuilder;
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::trace::TraceLayer;
use tracing::{Span, info, info_span};

use crate::error::ApiError;

const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");
const MAX_BODY_BYTES: usize = 64 * 1024;

pub(crate) fn apply(router: Router) -> Router {
    router.layer(
        ServiceBuilder::new()
            .map_request(|mut request: Request| {
                request.headers_mut().remove(REQUEST_ID);
                request
            })
            .layer(SetRequestIdLayer::new(REQUEST_ID, MakeRequestUuid))
            .layer(PropagateRequestIdLayer::new(REQUEST_ID))
            .layer(
                TraceLayer::new_for_http()
                    .make_span_with(|request: &Request| {
                        let route = request.extensions().get::<MatchedPath>();
                        let request_id = request
                            .headers()
                            .get(REQUEST_ID)
                            .and_then(|id| id.to_str().ok());
                        info_span!(
                            "http.request",
                            http.request.method = %request.method(),
                            http.route = route.map_or("<unmatched>", MatchedPath::as_str),
                            request.id = request_id,
                        )
                    })
                    .on_response(|response: &Response, latency: Duration, _: &Span| {
                        info!(
                            name: "http.request.completed",
                            {
                                http.response.status_code = response.status().as_u16(),
                                latency_ms = latency.as_millis(),
                            },
                            "Request completed."
                        );
                    })
                    .on_failure(()),
            )
            .layer(from_fn(limit_body)),
    )
}

async fn limit_body(request: Request, next: Next) -> Result<Response, ApiError> {
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, MAX_BODY_BYTES).await.map_err(|error| {
        if error
            .source()
            .is_some_and(<dyn std::error::Error>::is::<LengthLimitError>)
        {
            ApiError::payload_too_large()
        } else {
            ApiError::bad_body()
        }
    })?;
    Ok(next
        .run(Request::from_parts(parts, Body::from(bytes)))
        .await)
}
