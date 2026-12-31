use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use http_body_util::BodyExt as _;
use hyper::server::conn::http1;
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn wait_for_port(port: u16) {
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("server on port {port} did not bind in time");
}

fn spawn_gateway_with_config(config_path: &Path) -> ChildGuard {
    let child = Command::new(env!("CARGO_BIN_EXE_dev-gateway"))
        .env("GATEWAY_CONFIG", config_path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    ChildGuard(child)
}

/// Sends a raw HTTP/1.1 request and parses status line, headers, and body.
async fn raw_http_request(port: u16, raw: &[u8]) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(raw).await.unwrap();

    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp).await.unwrap();
        assert!(n > 0, "connection closed before headers");
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };

    let head_str = std::str::from_utf8(&buf[..header_end]).unwrap();
    let mut lines = head_str.split("\r\n");
    let status_line = lines.next().unwrap();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();

    let mut headers = Vec::new();
    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                content_length = val.parse().ok();
            }
            if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            }
            headers.push((key, val));
        }
    }

    let mut body = buf[header_end + 4..].to_vec();
    if let Some(len) = content_length {
        while body.len() < len {
            let n = stream.read(&mut tmp).await.unwrap();
            if n == 0 {
                break;
            }
            body.extend_from_slice(&tmp[..n]);
        }
        body.truncate(len);
    } else if is_chunked {
        while !body.windows(5).any(|w| w == b"0\r\n\r\n") {
            let n = stream.read(&mut tmp).await.unwrap();
            if n == 0 {
                break;
            }
            body.extend_from_slice(&tmp[..n]);
        }
        body = decode_chunked(&body);
    } else {
        stream.read_to_end(&mut body).await.unwrap();
    }

    (status, headers, body)
}

fn decode_chunked(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = data.windows(2).position(|w| w == b"\r\n") {
        let size_str = std::str::from_utf8(&data[..pos]).unwrap().trim();
        let size = usize::from_str_radix(size_str, 16).unwrap_or(0);
        data = &data[pos + 2..];
        if size == 0 {
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    out
}

fn header_val<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Spawns an Axum mock upstream that reads the full request body and echoes
/// method, URI, headers, and body back as JSON. Sleeps 2.5s on `/slow`.
async fn spawn_echo_upstream() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = axum::Router::new().fallback(|req: Request<Body>| async move {
        if req.uri().path() == "/slow" {
            tokio::time::sleep(Duration::from_millis(2500)).await;
        }
        let method = req.method().to_string();
        let uri = req.uri().to_string();
        let mut hdrs = serde_json::Map::new();
        for (k, v) in req.headers() {
            if let Ok(s) = v.to_str() {
                hdrs.insert(k.as_str().to_string(), Value::String(s.to_string()));
            }
        }
        // Always consume full body before answering so chunked 413 limits trip cleanly.
        let body_bytes = req.into_body().collect().await.unwrap().to_bytes();
        let body_str = String::from_utf8_lossy(&body_bytes).to_string();
        let payload = json!({
            "method": method,
            "uri": uri,
            "headers": hdrs,
            "body": body_str,
        });
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(payload.to_string()))
            .unwrap()
    });
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    port
}

#[tokio::test]
async fn health_request_id_headers_prefix_stripping_and_chunked_bodies() {
    let echo_port = spawn_echo_upstream().await;
    let gw_port = free_port().await;
    let dir = TempDirGuard::new("dev-gw-core");
    let cfg = dir.0.join("gateway.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
[server]
host = "127.0.0.1"
port = {gw_port}

[limits]
max_body_bytes = 32
request_timeout_secs = 1

[retries]
attempts = 3
backoff_ms = 20

[[routes]]
path = "/api"
target = "http://127.0.0.1:{echo_port}"
strip_prefix = true

[[routes]]
path = "/rewrite"
target = "http://127.0.0.1:{echo_port}"
strip_prefix = true
preserve_host = false
"#
        ),
    )
    .unwrap();

    let _gw = spawn_gateway_with_config(&cfg);
    wait_for_port(gw_port).await;

    // 1. Built-in /_gateway/health + generated X-Request-Id
    let (status, headers, body) = raw_http_request(
        gw_port,
        format!("GET /_gateway/health HTTP/1.1\r\nHost: 127.0.0.1:{gw_port}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await;
    assert_eq!(status, 200);
    assert!(header_val(&headers, "x-request-id").is_some());
    let health: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        health,
        json!({"status": "ok", "routes": 2, "scheme": "http"})
    );

    // 2a. Default http:// route preserves client Host (keeps Origin/Host aligned for CSRF checks),
    //     strips prefix (/api?a=1 -> /?a=1), propagates X-Forwarded-* and X-Request-Id,
    //     and strips custom Connection-nominated hop-by-hop headers.
    let req = format!(
        "GET /api?a=1 HTTP/1.1\r\n\
         Host: client-host.local:{gw_port}\r\n\
         Origin: http://client-host.local:{gw_port}\r\n\
         X-Forwarded-For: 10.0.0.1\r\n\
         X-Forwarded-For: 10.0.0.2\r\n\
         X-Request-Id: trace-42\r\n\
         Connection: close, X-Custom-Hop\r\n\
         X-Custom-Hop: secret\r\n\r\n"
    );
    let (status, headers, body) = raw_http_request(gw_port, req.as_bytes()).await;
    assert_eq!(status, 200);
    assert_eq!(header_val(&headers, "x-request-id"), Some("trace-42"));
    let echoed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(echoed["uri"], "/?a=1");
    assert_eq!(
        echoed["headers"]["host"],
        format!("client-host.local:{gw_port}")
    );
    assert_eq!(
        echoed["headers"]["origin"],
        format!("http://client-host.local:{gw_port}")
    );
    assert_eq!(
        echoed["headers"]["x-forwarded-host"],
        format!("client-host.local:{gw_port}")
    );
    assert_eq!(
        echoed["headers"]["x-forwarded-for"],
        "10.0.0.1, 10.0.0.2, 127.0.0.1"
    );
    assert_eq!(echoed["headers"]["x-forwarded-proto"], "http");
    assert_eq!(echoed["headers"]["x-request-id"], "trace-42");
    assert!(echoed["headers"].get("x-custom-hop").is_none());

    // 2b. Explicit preserve_host = false rewrites Host to upstream authority while keeping X-Forwarded-Host.
    let rewrite_req = format!(
        "GET /rewrite/check HTTP/1.1\r\n\
         Host: client-host.local:{gw_port}\r\n\
         Connection: close\r\n\r\n"
    );
    let (status, _, body) = raw_http_request(gw_port, rewrite_req.as_bytes()).await;
    assert_eq!(status, 200);
    let echoed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(echoed["uri"], "/check");
    assert_eq!(echoed["headers"]["host"], format!("127.0.0.1:{echo_port}"));
    assert_eq!(
        echoed["headers"]["x-forwarded-host"],
        format!("client-host.local:{gw_port}")
    );

    // 3. Chunked DELETE preserves body (does not get dropped by retry path)
    let del_payload = r#"{"ids":[1,2]}"#;
    let del_req = format!(
        "DELETE /api/items HTTP/1.1\r\n\
         Host: 127.0.0.1:{gw_port}\r\n\
         Transfer-Encoding: chunked\r\n\
         Connection: close\r\n\r\n\
         {:x}\r\n{del_payload}\r\n0\r\n\r\n",
        del_payload.len()
    );
    let (status, _, body) = raw_http_request(gw_port, del_req.as_bytes()).await;
    assert_eq!(status, 200);
    let echoed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(echoed["method"], "DELETE");
    assert_eq!(echoed["uri"], "/items");
    assert_eq!(echoed["body"], del_payload);

    // 4. Chunked GET also preserves body (Transfer-Encoding: chunked restored for Hyper client)
    let get_payload = r#"{"q":"rust"}"#;
    let get_req = format!(
        "GET /api/search HTTP/1.1\r\n\
         Host: 127.0.0.1:{gw_port}\r\n\
         Transfer-Encoding: chunked\r\n\
         Connection: close\r\n\r\n\
         {:x}\r\n{get_payload}\r\n0\r\n\r\n",
        get_payload.len()
    );
    let (status, _, body) = raw_http_request(gw_port, get_req.as_bytes()).await;
    assert_eq!(status, 200);
    let echoed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(echoed["method"], "GET");
    assert_eq!(echoed["uri"], "/search");
    assert_eq!(echoed["body"], get_payload);

    // 5. Fixed-length body exceeding max_body_bytes -> 413 JSON + X-Request-Id
    let big = "x".repeat(64);
    let fixed_413 = format!(
        "POST /api/upload HTTP/1.1\r\n\
         Host: 127.0.0.1:{gw_port}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n{big}",
        big.len()
    );
    let (status, headers, body) = raw_http_request(gw_port, fixed_413.as_bytes()).await;
    assert_eq!(status, 413);
    assert!(header_val(&headers, "x-request-id").is_some());
    let err_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(err_json["error"], "PAYLOAD_TOO_LARGE");

    // 6. Chunked body exceeding max_body_bytes -> 413 JSON + X-Request-Id
    let chunked_413 = format!(
        "POST /api/upload HTTP/1.1\r\n\
         Host: 127.0.0.1:{gw_port}\r\n\
         Transfer-Encoding: chunked\r\n\
         Connection: close\r\n\r\n\
         {:x}\r\n{big}\r\n0\r\n\r\n",
        big.len()
    );
    let (status, headers, body) = raw_http_request(gw_port, chunked_413.as_bytes()).await;
    assert_eq!(status, 413);
    assert!(header_val(&headers, "x-request-id").is_some());
    let err_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(err_json["error"], "PAYLOAD_TOO_LARGE");

    // 7. Slow upstream -> 504 JSON + X-Request-Id
    let slow_req =
        format!("GET /api/slow HTTP/1.1\r\nHost: 127.0.0.1:{gw_port}\r\nConnection: close\r\n\r\n");
    let (status, headers, body) = raw_http_request(gw_port, slow_req.as_bytes()).await;
    assert_eq!(status, 504);
    assert!(header_val(&headers, "x-request-id").is_some());
    let err_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(err_json["error"], "GATEWAY_TIMEOUT");

    // 8. Unmatched route -> 502 JSON
    let unmatched =
        format!("GET /unknown HTTP/1.1\r\nHost: 127.0.0.1:{gw_port}\r\nConnection: close\r\n\r\n");
    let (status, _, body) = raw_http_request(gw_port, unmatched.as_bytes()).await;
    assert_eq!(status, 502);
    let err_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(err_json["error"], "BAD_GATEWAY");
}

#[tokio::test]
async fn retries_bodyless_get_and_does_not_retry_post() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let flaky_port = listener.local_addr().unwrap().port();
    let get_hits = Arc::new(AtomicUsize::new(0));
    let post_hits = Arc::new(AtomicUsize::new(0));
    let get_hits_srv = Arc::clone(&get_hits);
    let post_hits_srv = Arc::clone(&post_hits);

    // Flaky server: drops first 2 connections for GET, returns 200 on 3rd.
    // For POST, drops the connection immediately and increments post_hits.
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let get_hits = Arc::clone(&get_hits_srv);
            let post_hits = Arc::clone(&post_hits_srv);
            tokio::spawn(async move {
                let mut peek = [0u8; 256];
                let n = stream.read(&mut peek).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&peek[..n]);
                if head.starts_with("POST ") {
                    post_hits.fetch_add(1, Ordering::SeqCst);
                    drop(stream);
                    return;
                }
                let attempt = get_hits.fetch_add(1, Ordering::SeqCst) + 1;
                if attempt < 3 {
                    drop(stream);
                    return;
                }
                let resp =
                    b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nrecovered";
                let _ = stream.write_all(resp).await;
            });
        }
    });

    let gw_port = free_port().await;
    let dir = TempDirGuard::new("dev-gw-retry");
    let cfg = dir.0.join("gateway.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
[server]
host = "127.0.0.1"
port = {gw_port}

[retries]
attempts = 3
backoff_ms = 20

[[routes]]
path = "/"
target = "http://127.0.0.1:{flaky_port}"
strip_prefix = false
"#
        ),
    )
    .unwrap();

    let _gw = spawn_gateway_with_config(&cfg);
    wait_for_port(gw_port).await;

    // Bodyless GET should retry and succeed on attempt 3.
    let (status, _, body) = raw_http_request(
        gw_port,
        format!("GET /flaky HTTP/1.1\r\nHost: 127.0.0.1:{gw_port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body, b"recovered");
    assert_eq!(get_hits.load(Ordering::SeqCst), 3);

    // POST must NOT retry.
    let (status, _, body) = raw_http_request(
        gw_port,
        format!(
            "POST /mutate HTTP/1.1\r\nHost: 127.0.0.1:{gw_port}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        )
        .as_bytes(),
    )
    .await;
    assert_eq!(status, 502);
    let err_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(err_json["error"], "BAD_GATEWAY");
    assert_eq!(post_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn websocket_upgrade_preserves_connection_header_and_tunnels_bidirectionally() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_port = listener.local_addr().unwrap().port();

    // Upstream verifying both `Upgrade: websocket` and `Connection: Upgrade`,
    // then echoing bytes over the upgraded raw stream.
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let app = axum::Router::new().fallback(|mut req: Request<Body>| async move {
            let has_upgrade = req
                .headers()
                .get(header::UPGRADE)
                .and_then(|v| v.to_str().ok())
                .map(|v| v.eq_ignore_ascii_case("websocket"))
                .unwrap_or(false);
            let has_conn_upgrade = req
                .headers()
                .get_all(header::CONNECTION)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .flat_map(|v| v.split(','))
                .any(|t| t.trim().eq_ignore_ascii_case("upgrade"));

            if !has_upgrade || !has_conn_upgrade {
                return Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .body(Body::from("missing upgrade headers"))
                    .unwrap();
            }

            let on_upgrade = hyper::upgrade::on(&mut req);
            tokio::spawn(async move {
                if let Ok(upgraded) = on_upgrade.await {
                    let mut io = TokioIo::new(upgraded);
                    let mut buf = [0u8; 64];
                    if let Ok(n) = io.read(&mut buf).await {
                        let _ = io.write_all(&buf[..n]).await;
                        let _ = io.flush().await;
                    }
                }
            });

            Response::builder()
                .status(StatusCode::SWITCHING_PROTOCOLS)
                .header(header::UPGRADE, HeaderValue::from_static("websocket"))
                .header(header::CONNECTION, HeaderValue::from_static("Upgrade"))
                .body(Body::empty())
                .unwrap()
        });

        let svc = TowerToHyperService::new(app);
        let _ = http1::Builder::new()
            .serve_connection(TokioIo::new(stream), svc)
            .with_upgrades()
            .await;
    });

    let gw_port = free_port().await;
    let dir = TempDirGuard::new("dev-gw-ws");
    let cfg = dir.0.join("gateway.toml");
    std::fs::write(
        &cfg,
        format!(
            "[server]\nhost = \"127.0.0.1\"\nport = {gw_port}\n\n[[routes]]\npath = \"/\"\ntarget = \"http://127.0.0.1:{ws_port}\"\nstrip_prefix = false\n"
        ),
    )
    .unwrap();

    let _gw = spawn_gateway_with_config(&cfg);
    wait_for_port(gw_port).await;

    let mut client = TcpStream::connect(("127.0.0.1", gw_port)).await.unwrap();
    let handshake = format!(
        "GET /ws HTTP/1.1\r\n\
         Host: 127.0.0.1:{gw_port}\r\n\
         Upgrade: websocket\r\n\
         Connection: keep-alive, Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    );
    client.write_all(handshake.as_bytes()).await.unwrap();

    let mut resp_buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        let n = client.read(&mut tmp).await.unwrap();
        assert!(n > 0);
        resp_buf.extend_from_slice(&tmp[..n]);
        if resp_buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let resp_head = std::str::from_utf8(&resp_buf).unwrap();
    assert!(
        resp_head.starts_with("HTTP/1.1 101 "),
        "expected 101, got: {resp_head}"
    );

    // Send raw tunnel bytes and expect them echoed back through copy_bidirectional.
    let msg = b"hello over tunnel";
    client.write_all(msg).await.unwrap();
    client.flush().await.unwrap();

    let mut echoed = vec![0u8; msg.len()];
    client.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, msg);
}

#[tokio::test]
async fn binds_localhost_hostname_via_env_fallback() {
    let dir = TempDirGuard::new("dev-gw-localhost");
    let gw_port = free_port().await;

    let child = Command::new(env!("CARGO_BIN_EXE_dev-gateway"))
        .current_dir(&dir.0)
        .env_remove("GATEWAY_CONFIG")
        .env("GATEWAY_HOST", "localhost")
        .env("GATEWAY_PORT", gw_port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _gw = ChildGuard(child);

    // Connect using ("localhost", gw_port) so IPv4 or IPv6 loopback both succeed.
    for _ in 0..100 {
        if TcpStream::connect(("localhost", gw_port)).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let mut stream = TcpStream::connect(("localhost", gw_port)).await.unwrap();
    stream
        .write_all(
            format!(
                "GET /_gateway/health HTTP/1.1\r\nHost: localhost:{gw_port}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 200 OK"), "got: {out}");
    assert!(out.contains(r#""status":"ok""#));
}
