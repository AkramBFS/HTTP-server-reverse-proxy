use axum::body::{Body, HttpBody as _};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, Version};
use http_body_util::{BodyExt, LengthLimitError};
use std::time::Duration;
use tokio::time::sleep;
use tracing::debug;

use crate::client::HttpClient;
use crate::config::RetryConfig;
use crate::errors::GatewayError;

/// Dispatches a request through the shared connection pool and streams the
/// response back without buffering the entire body into memory.
pub async fn forward_request(
    client: &HttpClient,
    mut req: Request<Body>,
    retry: RetryConfig,
    allow_retry: bool,
) -> Result<hyper::Response<Body>, GatewayError> {
    // Outbound client pool speaks HTTP/1.1.
    *req.version_mut() = Version::HTTP_11;

    if allow_retry && retry.attempts > 1 {
        return forward_retryable_request(client, req, retry).await;
    }

    let response = client.request(req).await.map_err(classify_upstream_error)?;

    // Convert hyper::body::Incoming -> axum::body::Body without buffering.
    let (parts, incoming) = response.into_parts();
    let body = Body::new(incoming.map_err(axum::Error::new));

    Ok(hyper::Response::from_parts(parts, body))
}

/// Returns true only for safe, idempotent methods whose request is confirmed
/// to have no body (no `Transfer-Encoding`, absent or single `Content-Length: 0`,
/// and exact body size hint of `0`). Call before `strip_hop_by_hop`.
pub fn is_retryable_request(req: &Request<Body>) -> bool {
    matches!(
        *req.method(),
        Method::GET | Method::HEAD | Method::OPTIONS | Method::DELETE
    ) && !req.headers().contains_key(header::TRANSFER_ENCODING)
        && has_zero_content_length(req.headers())
        && req.body().size_hint().exact() == Some(0)
}

async fn forward_retryable_request(
    client: &HttpClient,
    req: Request<Body>,
    retry: RetryConfig,
) -> Result<hyper::Response<Body>, GatewayError> {
    let (parts, _) = req.into_parts();
    let attempts = retry.attempts.max(1);

    for attempt in 1..=attempts {
        let mut rebuilt = Request::builder()
            .method(parts.method.clone())
            .uri(parts.uri.clone())
            .version(Version::HTTP_11)
            .body(Body::empty())
            .map_err(|e| {
                GatewayError::InternalServerError(format!(
                    "Failed to rebuild retryable upstream request: {e}"
                ))
            })?;
        *rebuilt.headers_mut() = parts.headers.clone();

        match client.request(rebuilt).await {
            Ok(response) => {
                let (parts, incoming) = response.into_parts();
                let body = Body::new(incoming.map_err(axum::Error::new));
                return Ok(hyper::Response::from_parts(parts, body));
            }
            Err(err) if attempt < attempts && is_retryable_upstream_error(&err) => {
                debug!(
                    "Upstream request failed on attempt {}/{}; retrying in {}ms: {}",
                    attempt, attempts, retry.backoff_ms, err
                );
                sleep(Duration::from_millis(retry.backoff_ms)).await;
            }
            Err(err) => return Err(classify_upstream_error(err)),
        }
    }

    Err(GatewayError::BadGateway(
        "Upstream request failed after retries".to_string(),
    ))
}

fn has_zero_content_length(headers: &HeaderMap<HeaderValue>) -> bool {
    let mut values = headers.get_all(header::CONTENT_LENGTH).iter();
    match (values.next(), values.next()) {
        (None, _) => true,
        (Some(val), None) => {
            val.to_str().ok().and_then(|s| s.trim().parse::<u64>().ok()) == Some(0)
        }
        (Some(_), Some(_)) => false,
    }
}

fn is_retryable_upstream_error(err: &hyper_util::client::legacy::Error) -> bool {
    if err.is_connect() {
        return true;
    }

    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(inner) = source {
        if let Some(hyper_err) = inner.downcast_ref::<hyper::Error>() {
            if hyper_err.is_incomplete_message() || hyper_err.is_closed() {
                return true;
            }
        }
        if let Some(io_err) = inner.downcast_ref::<std::io::Error>() {
            if matches!(
                io_err.kind(),
                std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::NotConnected
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::UnexpectedEof
            ) {
                return true;
            }
        }
        source = inner.source();
    }

    false
}

/// Maps upstream and streaming request-body failures into HTTP gateway errors.
fn classify_upstream_error(err: hyper_util::client::legacy::Error) -> GatewayError {
    let message = err.to_string();
    let mut io_kind: Option<std::io::ErrorKind> = None;

    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(&err);
    while let Some(inner) = source {
        if inner.downcast_ref::<LengthLimitError>().is_some() {
            return GatewayError::PayloadTooLarge(
                "Request body exceeds configured limit".to_string(),
            );
        }

        if let Some(io_err) = inner.downcast_ref::<std::io::Error>() {
            let kind = io_err.kind();
            if matches!(
                kind,
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::ConnectionRefused
            ) || io_kind.is_none()
            {
                io_kind = Some(kind);
            }
        }

        source = inner.source();
    }

    match io_kind {
        Some(std::io::ErrorKind::ConnectionRefused) => {
            GatewayError::BadGateway(format!("Upstream connection refused: {message}"))
        }
        Some(std::io::ErrorKind::TimedOut) => {
            GatewayError::GatewayTimeout(format!("Upstream connection timed out: {message}"))
        }
        Some(_) => GatewayError::BadGateway(format!("Upstream I/O error: {message}")),
        None => GatewayError::BadGateway(format!("Upstream error: {message}")),
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{header, Method, Request};

    use super::is_retryable_request;

    #[test]
    fn allows_empty_idempotent_requests() {
        let get = Request::builder()
            .method(Method::GET)
            .uri("/items")
            .body(Body::empty())
            .unwrap();
        assert!(is_retryable_request(&get));

        let del = Request::builder()
            .method(Method::DELETE)
            .uri("/items/1")
            .header(header::CONTENT_LENGTH, "0")
            .body(Body::empty())
            .unwrap();
        assert!(is_retryable_request(&del));
    }

    #[test]
    fn rejects_non_idempotent_chunked_or_non_empty_requests() {
        let post = Request::builder()
            .method(Method::POST)
            .uri("/items")
            .body(Body::empty())
            .unwrap();
        assert!(!is_retryable_request(&post));

        let chunked_delete = Request::builder()
            .method(Method::DELETE)
            .uri("/items")
            .header(header::TRANSFER_ENCODING, "chunked")
            .body(Body::empty())
            .unwrap();
        assert!(!is_retryable_request(&chunked_delete));

        let body_delete = Request::builder()
            .method(Method::DELETE)
            .uri("/items")
            .body(Body::from("{\"ids\":[1]}"))
            .unwrap();
        assert!(!is_retryable_request(&body_delete));

        let invalid_cl = Request::builder()
            .method(Method::GET)
            .uri("/items")
            .header(header::CONTENT_LENGTH, "invalid")
            .body(Body::empty())
            .unwrap();
        assert!(!is_retryable_request(&invalid_cl));
    }
}
