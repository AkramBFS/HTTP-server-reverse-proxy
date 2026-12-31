# Module Reference

Per-file/module documentation for both crates.

---

## dev-gateway

### `crates/dev-gateway/src/main.rs`
**Purpose**: Application bootstrap — installs `ring` crypto provider, loads config, initializes `tracing_subscriber` (default `dev_gateway=info,axum=info`), constructs the shared client pool and optional TLS acceptor, registers `GET /_gateway/health` and the fallback `proxy_handler` with middleware (`log_requests` → `body_limit` → `request_timeout`), binds TCP (IPv4, IPv6, or hostname), and runs with graceful `SIGINT`/`SIGTERM` shutdown.

### `crates/dev-gateway/src/config.rs`
**Purpose**: Load and validate `GatewayConfig` with strict TOML deserialization (`#[serde(deny_unknown_fields)]`).

**Key Types & Functions**:
- `GatewayConfig { bind_host, bind_port, routes, max_body_bytes, request_timeout_secs, retry, tls }`
- `TlsConfig { cert_path, key_path, self_signed }`
- `RouteConfig { path, target, strip_prefix, preserve_host }`
- `RetryConfig { attempts, backoff_ms }`
- `GatewayConfig::load() -> Result<Self, String>`
- `GatewayConfig::parse_toml(raw: &str, base_dir: Option<&Path>) -> Result<Self, String>`
- `GatewayConfig::validate(&self) -> Result<(), String>`
- `GatewayConfig::scheme(&self) -> &'static str`

### `crates/dev-gateway/src/client.rs`
**Purpose**: Constructs the shared `HttpClient` (`hyper_util::client::legacy::Client<HttpsConnector<HttpConnector>, Body>`) supporting both `http://` and `https://` upstreams (`webpki-roots`, HTTP/1.1, TCP nodelay, 60s keepalive, 10s connect timeout, 32 max idle connections per host).

### `crates/dev-gateway/src/tls.rs`
**Purpose**: Inbound TLS termination and HTTP/1.1 TLS accept loop.

**Key Functions**:
- `build_tls_acceptor(tls: &TlsConfig) -> Result<TlsAcceptor, String>` — loads PEM cert/key or generates a self-signed cert (`localhost`, `127.0.0.1`, `::1`), sets `alpn_protocols = [b"http/1.1"]`.
- `serve_tls<F>(tcp_listener, app, acceptor, shutdown)` — pins `shutdown` once outside the accept loop, enforces 10s handshake and header-read timeouts, tracks connections in a `JoinSet`, signals graceful HTTP/1.1 shutdown on exit, and drains active connections up to 10s. Wraps streams in `ShutdownTlsStream` for bounded (2s) TLS `close_notify`.

### `crates/dev-gateway/src/errors.rs`
**Purpose**: Maps `GatewayError` variants (`BadGateway` → 502, `GatewayTimeout` → 504, `PayloadTooLarge` → 413, `InternalServerError` → 500) into JSON `{"error": "...", "message": "..."}` responses.

### `crates/dev-gateway/src/routes/mod.rs`
**Purpose**: Boundary-safe route matching, prefix rewriting, and upstream URI assembly.

**Public Functions**:
- `resolve_route<'a>(path: &str, routes: &'a [RouteConfig]) -> Option<&'a RouteConfig>`
- `rewrite_path<'a>(path: &'a str, prefix: &str, strip: bool) -> &'a str`
- `build_upstream_uri(target: &str, rewritten_path: &str, query: Option<&str>) -> Result<hyper::Uri, String>`

### `crates/dev-gateway/src/proxy/mod.rs`
**Purpose**: `GatewayState` and catch-all `proxy_handler`. Resolves route, builds upstream URI, classifies upgrade/chunked/retry eligibility before header mutation, injects forwarded headers, strips hop-by-hop headers (restoring `Transfer-Encoding: chunked` for chunked requests without `Content-Length`), optionally rewrites `Host` when `!route.preserve_host`, forwards upstream, and upgrades `101` responses.

### `crates/dev-gateway/src/proxy/headers.rs`
**Purpose**: HTTP header transformation helpers.

**Public Functions**:
- `is_upgrade_request(headers: &HeaderMap) -> bool`
- `strip_hop_by_hop(headers: &mut HeaderMap, preserve_upgrade: bool)`
- `inject_forwarded_headers<B>(req: &mut Request<B>, client_ip: &str, scheme: &str)`
- `rewrite_host_header(headers: &mut HeaderMap, upstream_uri: &hyper::Uri)`

### `crates/dev-gateway/src/proxy/forward.rs`
**Purpose**: Streaming HTTP/1.1 request forwarding, retry predicate/loop, and upstream/body error classification.

**Public Functions**:
- `forward_request(client, req, retry, allow_retry) -> Result<hyper::Response<Body>, GatewayError>`
- `is_retryable_request(req: &Request<Body>) -> bool`

### `crates/dev-gateway/src/proxy/upgrade.rs`
**Purpose**: `handle_upgrade(client_upgrade, response)` extracts the upstream `OnUpgrade` future and spawns a `tokio::io::copy_bidirectional` task bridging both sides.

### `crates/dev-gateway/src/middleware/logging.rs`
**Purpose**: `log_requests(req, next)` — reuses or generates `X-Request-Id`, forwards it upstream, echoes it on the response, and emits one structured `tracing::info!` line per request.

### `crates/dev-gateway/src/middleware/limits.rs`
**Purpose**:
- `body_limit(State, req, next)` — checks `Content-Length` upfront and wraps streaming bodies in `http_body_util::Limited` (`413` JSON).
- `request_timeout(State, req, next)` — bounds request execution with `tokio::time::timeout` (`504` JSON).

---

## todo-api

### `crates/todo-api/src/main.rs`
**Purpose**: Loads `AppConfig`, initializes `tracing_subscriber`, builds `create_router(AppState::new())`, binds `(host, port)`, and runs with graceful shutdown.

### `crates/todo-api/src/config.rs`
**Purpose**: Loads `SERVER_HOST`, `SERVER_PORT`, and `APP_ENV` from `.env` / environment with defaults.

### `crates/todo-api/src/models/mod.rs`
**Purpose**: Serde structs `Todo`, `CreateTodo`, and `UpdateTodo`.

### `crates/todo-api/src/errors.rs`
**Purpose**: `AppError` (`NotFound` → 404, `BadRequest` → 400, `InternalServerError` → 500) → JSON `{"error", "message"}`.

### `crates/todo-api/src/handlers/mod.rs` & `health.rs`
**Purpose**: CRUD handlers (`create_todo`, `list_todos`, `get_todo`, `update_todo`, `delete_todo`) with title trimming and monotonic `AtomicU64` IDs, plus `health_check`.

### `crates/todo-api/src/routes/mod.rs` & `v1_routes.rs`
**Purpose**: `AppState { db, next_id }`, `create_router`, `/health`, `/api/v1/todos`, `/api/v1/todos/:id`, and router unit tests.
