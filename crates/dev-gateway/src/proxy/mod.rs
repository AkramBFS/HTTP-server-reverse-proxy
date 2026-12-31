pub mod forward;
pub mod headers;
pub mod upgrade;

use std::sync::Arc;

use axum::{
    body::Body,
    extract::{ConnectInfo, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use hyper::{upgrade::OnUpgrade, Request};
use tracing::debug;

use crate::client::HttpClient;
use crate::config::GatewayConfig;
use crate::errors::GatewayError;
use crate::routes;

/// Shared state passed to handlers and middleware via Axum's `State` extractor.
#[derive(Clone)]
pub struct GatewayState {
    pub config: Arc<GatewayConfig>,
    pub client: Arc<HttpClient>,
    /// Inbound protocol scheme ("http" or "https") for `X-Forwarded-Proto`.
    pub scheme: &'static str,
}

/// The single catch-all proxy handler.
///
/// 1. Resolves the target upstream from the configured route table.
/// 2. Rewrites the path if prefix stripping is enabled and builds the upstream URI.
/// 3. Classifies upgrade and retry eligibility before mutating hop-by-hop headers.
/// 4. Injects `X-Forwarded-*` headers, strips hop-by-hop headers, and rewrites `Host`.
/// 5. Streams the request upstream (with retries when safe) and streams the response back,
///    or establishes a bidirectional tunnel for `101 Switching Protocols` upgrades.
pub async fn proxy_handler(
    State(state): State<GatewayState>,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    mut req: Request<Body>,
) -> Result<Response, GatewayError> {
    let original_path = req.uri().path().to_string();
    let query = req.uri().query().map(ToOwned::to_owned);

    // Step 1: Route resolution.
    let route = routes::resolve_route(&original_path, &state.config.routes).ok_or_else(|| {
        GatewayError::BadGateway(format!("No route matched path {original_path}"))
    })?;

    // Step 2: Path rewriting and upstream URI construction.
    let rewritten_path = routes::rewrite_path(&original_path, &route.path, route.strip_prefix);
    let upstream_uri = routes::build_upstream_uri(&route.target, rewritten_path, query.as_deref())
        .map_err(GatewayError::InternalServerError)?;

    debug!(
        "{} {} -> {} (route: {})",
        req.method(),
        req.uri(),
        upstream_uri,
        route.path
    );

    // Step 3: Inspect hop-by-hop framing & upgrade intent *before* stripping headers.
    let is_upgrade = headers::is_upgrade_request(req.headers());
    let is_chunked = req.headers().contains_key(header::TRANSFER_ENCODING);
    let allow_retry = !is_upgrade && forward::is_retryable_request(&req);

    // Step 4: Extract client upgrade future before dispatching (only for upgrades).
    let client_upgrade: Option<OnUpgrade> = if is_upgrade {
        req.extensions_mut().remove::<OnUpgrade>()
    } else {
        None
    };

    // Step 5: Inject X-Forwarded-* headers before rewriting Host, then sanitize hop-by-hop headers.
    headers::inject_forwarded_headers(&mut req, &addr.ip().to_string(), state.scheme);
    headers::strip_hop_by_hop(req.headers_mut(), is_upgrade);

    // Restore `Transfer-Encoding: chunked` when the inbound request was chunked without
    // Content-Length so Hyper's HTTP/1.1 client preserves bodies on GET/HEAD as well.
    if is_chunked && !is_upgrade && !req.headers().contains_key(header::CONTENT_LENGTH) {
        req.headers_mut().insert(
            header::TRANSFER_ENCODING,
            HeaderValue::from_static("chunked"),
        );
    }

    if !route.preserve_host {
        headers::rewrite_host_header(req.headers_mut(), &upstream_uri);
    }

    // Step 6: Rewrite the request URI to the upstream target.
    *req.uri_mut() = upstream_uri;

    // Step 7: Dispatch upstream.
    let mut response =
        forward::forward_request(&state.client, req, state.config.retry, allow_retry).await?;

    // Step 8: Handle WebSocket / HTTP upgrade if upstream responded with 101.
    if is_upgrade && response.status() == StatusCode::SWITCHING_PROTOCOLS {
        let client_up = client_upgrade.ok_or_else(|| {
            GatewayError::BadGateway(
                "Client connection does not support protocol upgrade".to_string(),
            )
        })?;
        headers::strip_hop_by_hop(response.headers_mut(), true);
        response = upgrade::handle_upgrade(client_up, response)?;
        return Ok(response.into_response());
    }

    // Step 9: Sanitize response headers.
    headers::strip_hop_by_hop(response.headers_mut(), false);

    Ok(response.into_response())
}
