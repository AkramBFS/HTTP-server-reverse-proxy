use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::{
    body::Body,
    http::{HeaderName, HeaderValue, Request},
    middleware::Next,
    response::Response,
};
use tracing::info;

pub const REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

static REQUEST_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Outermost request middleware that attaches/propagates `X-Request-Id`
/// and emits one structured `tracing::info!` line per completed request.
pub async fn log_requests(mut req: Request<Body>, next: Next) -> Response {
    let request_id = resolve_or_generate_request_id(req.headers());
    if let Ok(value) = HeaderValue::from_str(&request_id) {
        req.headers_mut().insert(REQUEST_ID_HEADER, value);
    }

    let method = req.method().clone();
    let original_uri = req.uri().to_string();
    let start = Instant::now();

    let mut response = next.run(req).await;

    if let Ok(value) = HeaderValue::from_str(&request_id) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }

    let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
    info!(
        request_id = %request_id,
        method = %method,
        uri = %original_uri,
        status = response.status().as_u16(),
        latency_ms = format_args!("{latency_ms:.2}"),
        "request"
    );

    response
}

fn resolve_or_generate_request_id(headers: &axum::http::HeaderMap) -> String {
    if let Some(existing) = headers
        .get(&REQUEST_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty() && HeaderValue::from_str(v).is_ok())
    {
        return existing.to_string();
    }

    generate_request_id()
}

fn generate_request_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = REQUEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{millis:x}-{seq:x}")
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue};

    use super::{resolve_or_generate_request_id, REQUEST_ID_HEADER};

    #[test]
    fn reuses_valid_incoming_request_id() {
        let mut headers = HeaderMap::new();
        headers.insert(REQUEST_ID_HEADER, HeaderValue::from_static("req-abc-123"));

        assert_eq!(resolve_or_generate_request_id(&headers), "req-abc-123");
    }

    #[test]
    fn generates_unique_id_when_missing_or_blank() {
        let mut headers = HeaderMap::new();
        headers.insert(REQUEST_ID_HEADER, HeaderValue::from_static("   "));

        let first = resolve_or_generate_request_id(&headers);
        let second = resolve_or_generate_request_id(&headers);

        assert!(!first.is_empty());
        assert_ne!(first, second);
    }
}
