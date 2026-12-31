use std::time::Duration;

use axum::{
    body::Body,
    extract::State,
    http::{header, Request},
    middleware::Next,
    response::{IntoResponse, Response},
};
use http_body_util::Limited;

use crate::errors::GatewayError;
use crate::proxy::GatewayState;

/// Enforces `max_body_bytes` without buffering the request body:
/// - Rejects fixed-length requests upfront when `Content-Length` exceeds the limit.
/// - Wraps the streaming body in `http_body_util::Limited` so chunked/unknown-length
///   bodies fail cleanly with `413 Payload Too Large` as chunks stream through.
pub async fn body_limit(
    State(state): State<GatewayState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let max_bytes = state.config.max_body_bytes;

    let declared_too_large = req
        .headers()
        .get_all(header::CONTENT_LENGTH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|s| s.trim().parse::<u64>().ok())
        .any(|len| len > max_bytes as u64);

    if declared_too_large {
        return GatewayError::PayloadTooLarge(format!(
            "Request body exceeds limit of {max_bytes} bytes"
        ))
        .into_response();
    }

    let req = req.map(|body| Body::new(Limited::new(body, max_bytes)));
    next.run(req).await
}

/// Bounds request processing time and returns a JSON `504 Gateway Timeout`
/// response when the configured limit expires.
pub async fn request_timeout(
    State(state): State<GatewayState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let timeout_secs = state.config.request_timeout_secs;

    match tokio::time::timeout(Duration::from_secs(timeout_secs), next.run(req)).await {
        Ok(response) => response,
        Err(_) => GatewayError::GatewayTimeout(format!("Request timed out after {timeout_secs}s"))
            .into_response(),
    }
}
