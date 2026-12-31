use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Request};

/// Standard RFC 9110 hop-by-hop headers that must not be forwarded across hops.
/// `Upgrade` and `Connection: Upgrade` are preserved during protocol upgrades.
const HOP_BY_HOP_HEADERS: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailers",
    "transfer-encoding",
    "upgrade",
];

/// Returns true when the request is a valid HTTP protocol upgrade request
/// (`Upgrade` header present and `Connection` includes the `upgrade` token).
pub fn is_upgrade_request(headers: &HeaderMap) -> bool {
    if !headers.contains_key(header::UPGRADE) {
        return false;
    }

    headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
}

/// Strips standard hop-by-hop headers as well as any custom headers nominated
/// in the `Connection` header (RFC 9110 Section 7.6.1).
///
/// When `preserve_upgrade` is true, `Upgrade` is kept and `Connection: Upgrade`
/// is re-inserted so WebSocket handshakes remain RFC 6455 compliant.
pub fn strip_hop_by_hop(headers: &mut HeaderMap, preserve_upgrade: bool) {
    let connection_tokens: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .filter_map(|token| HeaderName::from_bytes(token.as_bytes()).ok())
        .collect();

    for name in connection_tokens {
        if preserve_upgrade && name == header::UPGRADE {
            continue;
        }
        headers.remove(&name);
    }

    for name in HOP_BY_HOP_HEADERS {
        if preserve_upgrade && *name == "upgrade" {
            continue;
        }
        headers.remove(*name);
    }

    if preserve_upgrade {
        headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    }
}

/// Injects `X-Forwarded-For`, `X-Forwarded-Host`, and `X-Forwarded-Proto`
/// onto an outbound proxy request. Call this before rewriting `Host`.
pub fn inject_forwarded_headers<B>(req: &mut Request<B>, client_ip: &str, scheme: &str) {
    let original_host = req.headers().get(header::HOST).cloned().or_else(|| {
        req.uri()
            .authority()
            .and_then(|a| HeaderValue::from_str(a.as_str()).ok())
    });

    let headers = req.headers_mut();

    append_x_forwarded_for(headers, client_ip);

    if let Some(host) = original_host {
        headers.insert(HeaderName::from_static("x-forwarded-host"), host);
    }

    let proto = match scheme {
        "https" => HeaderValue::from_static("https"),
        other => HeaderValue::from_str(other).unwrap_or_else(|_| HeaderValue::from_static("http")),
    };
    headers.insert(HeaderName::from_static("x-forwarded-proto"), proto);
}

/// Rewrites the outbound `Host` header to match the upstream target's authority
/// so virtual-hosted and `https://` upstreams receive the expected host.
pub fn rewrite_host_header(headers: &mut HeaderMap, upstream_uri: &hyper::Uri) {
    if let Some(authority) = upstream_uri.authority() {
        if let Ok(value) = HeaderValue::from_str(authority.as_str()) {
            headers.insert(header::HOST, value);
        }
    }
}

fn append_x_forwarded_for(headers: &mut HeaderMap, client_ip: &str) {
    let mut parts: Vec<String> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    parts.push(client_ip.to_string());

    if let Ok(value) = HeaderValue::from_str(&parts.join(", ")) {
        headers.insert(HeaderName::from_static("x-forwarded-for"), value);
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{header, HeaderMap, HeaderValue, Request};

    use super::{
        inject_forwarded_headers, is_upgrade_request, rewrite_host_header, strip_hop_by_hop,
    };

    #[test]
    fn detects_upgrade_only_with_connection_token() {
        let mut headers = HeaderMap::new();
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        assert!(!is_upgrade_request(&headers));

        headers.insert(
            header::CONNECTION,
            HeaderValue::from_static("keep-alive, Upgrade"),
        );
        assert!(is_upgrade_request(&headers));
    }

    #[test]
    fn strips_hop_by_hop_and_connection_nominated_headers() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONNECTION,
            HeaderValue::from_static("keep-alive, X-Custom-Hop"),
        );
        headers.insert("x-custom-hop", HeaderValue::from_static("secret"));
        headers.insert("x-end-to-end", HeaderValue::from_static("keep"));

        strip_hop_by_hop(&mut headers, false);

        assert!(!headers.contains_key(header::CONNECTION));
        assert!(!headers.contains_key("x-custom-hop"));
        assert_eq!(
            headers.get("x-end-to-end"),
            Some(&HeaderValue::from_static("keep"))
        );
    }

    #[test]
    fn preserves_upgrade_and_restores_connection_upgrade() {
        let mut headers = HeaderMap::new();
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        headers.insert(
            header::CONNECTION,
            HeaderValue::from_static("keep-alive, Upgrade, X-Hop"),
        );
        headers.insert("x-hop", HeaderValue::from_static("drop-me"));

        strip_hop_by_hop(&mut headers, true);

        assert_eq!(
            headers.get(header::UPGRADE),
            Some(&HeaderValue::from_static("websocket"))
        );
        assert_eq!(
            headers.get(header::CONNECTION),
            Some(&HeaderValue::from_static("Upgrade"))
        );
        assert!(!headers.contains_key("x-hop"));
    }

    #[test]
    fn appends_multiple_x_forwarded_for_lines() {
        let mut request = Request::builder()
            .header("x-forwarded-for", "10.0.0.1")
            .header("x-forwarded-for", "10.0.0.2")
            .body(Body::empty())
            .unwrap();

        inject_forwarded_headers(&mut request, "127.0.0.1", "http");

        assert_eq!(
            request.headers().get("x-forwarded-for"),
            Some(&HeaderValue::from_static("10.0.0.1, 10.0.0.2, 127.0.0.1"))
        );
    }

    #[test]
    fn sets_x_forwarded_proto_and_host_from_uri_fallback() {
        let mut request = Request::builder()
            .uri("https://gw.example.local:8443/items")
            .body(Body::empty())
            .unwrap();

        inject_forwarded_headers(&mut request, "127.0.0.1", "https");

        assert_eq!(
            request.headers().get("x-forwarded-proto"),
            Some(&HeaderValue::from_static("https"))
        );
        assert_eq!(
            request.headers().get("x-forwarded-host"),
            Some(&HeaderValue::from_static("gw.example.local:8443"))
        );
    }

    #[test]
    fn rewrites_host_header_to_upstream_authority() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8080"));
        let upstream: hyper::Uri = "https://api.example.com:8443/v1".parse().unwrap();

        rewrite_host_header(&mut headers, &upstream);

        assert_eq!(
            headers.get(header::HOST),
            Some(&HeaderValue::from_static("api.example.com:8443"))
        );
    }
}
