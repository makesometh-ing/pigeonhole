use std::error::Error as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{ConnectInfo, MatchedPath, Request};
use axum::http::{HeaderName, header};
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

pub(crate) fn apply(router: Router, trusted_proxy_hops: u32, timeout: Duration) -> Router {
    router.layer(
        ServiceBuilder::new()
            .map_request(move |mut request: Request| {
                request.headers_mut().remove(REQUEST_ID);
                if let Some(value) = request.headers_mut().get_mut(header::AUTHORIZATION) {
                    value.set_sensitive(true);
                }
                if request.extensions().get::<IpAddr>().is_none() {
                    let ip = client_ip(&request, trusted_proxy_hops);
                    request.extensions_mut().insert(ip);
                }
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
                        let latency_ms = u64::try_from(latency.as_millis()).unwrap_or(u64::MAX);
                        info!(
                            name: "http.request.completed",
                            {
                                http.response.status_code = response.status().as_u16(),
                                latency_ms,
                            },
                            "Request completed."
                        );
                    })
                    .on_failure(()),
            )
            .layer(from_fn(move |request, next: Next| async move {
                tokio::time::timeout(timeout, next.run(request))
                    .await
                    .map_err(|_elapsed| ApiError::request_timeout())
            })),
    )
}

fn client_ip(request: &Request, trusted_proxy_hops: u32) -> IpAddr {
    let Some(ConnectInfo(peer)) = request.extensions().get::<ConnectInfo<SocketAddr>>() else {
        return IpAddr::V4(Ipv4Addr::UNSPECIFIED);
    };
    // Count entries from the right end of X-Forwarded-For, across all header fields.
    // With n trusted proxies, the n-th entry from the right is the client IP.
    // Use the peer address with zero trusted proxies or an absent or invalid entry.
    let forwarded = trusted_proxy_hops.checked_sub(1).and_then(|offset| {
        request
            .headers()
            .get_all("x-forwarded-for")
            .iter()
            .rev()
            .flat_map(|value| value.as_bytes().rsplit(|&byte| byte == b','))
            .nth(usize::try_from(offset).ok()?)
            .and_then(|entry| {
                std::str::from_utf8(entry)
                    .ok()?
                    .trim()
                    .parse::<IpAddr>()
                    .ok()
            })
    });
    forwarded.unwrap_or_else(|| peer.ip())
}

pub(crate) async fn limit_body(request: Request, next: Next) -> Result<Response, ApiError> {
    let max_content_length = u64::try_from(MAX_BODY_BYTES).unwrap_or(u64::MAX);
    if request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
        .is_some_and(|length| length > max_content_length)
    {
        return Err(ApiError::payload_too_large());
    }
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
