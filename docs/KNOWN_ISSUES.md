# Known Issues & Observations

This document tracks remaining architectural limitations and resolved items.

---

## Resolved Items

- **Inbound & Outbound TLS**: Supported via `ring`-only `rustls` / `tokio-rustls` (PEM or self-signed, HTTP/1.1 ALPN, handshake/header timeouts, graceful connection draining, bounded `close_notify`) and `hyper-rustls` (`webpki-roots`).
- **Scheme-aware `X-Forwarded-Proto` & Configurable `Host` Handling**: `X-Forwarded-Proto` reflects `http`/`https`, `X-Forwarded-Host` preserves the client host (with URI authority fallback), and per-route `preserve_host` defaults to `true` for `http://` targets and `false` for `https://` targets.
- **Chunked Idempotent Bodies**: Retry eligibility and `Transfer-Encoding` presence are inspected before hop-by-hop stripping; chunked `GET`/`DELETE` requests never drop bodies and `Transfer-Encoding: chunked` is restored for Hyper's HTTP/1.1 client.
- **WebSocket Upgrade Headers**: `strip_hop_by_hop` strips RFC 9110 `Connection`-nominated tokens while keeping `Upgrade` and restoring `Connection: Upgrade` during valid protocol upgrades.
- **Consistent JSON `413`/`504` & Structured Logging**: Middleware uses `axum::middleware::from_fn` (`log_requests` → `body_limit` → `request_timeout`), logging every request (including `413`/`504`) via `tracing::info!` without hand-rolled calendar math.
- **Gateway Health Endpoint & Correlation IDs**: Built-in `GET /_gateway/health` and `X-Request-Id` generation/propagation are implemented.
- **Test Coverage**: Both crates now have automated unit tests and `dev-gateway` has end-to-end integration tests covering HTTP, TLS, chunked framing, limits, timeouts, retries, and WebSocket upgrades.
- **`todo-api` Monotonic IDs & Title Trimming**: Uses `AtomicU64` so deleted IDs are never reused, trims stored titles, and has router unit tests.

---

## Remaining Limitations

### dev-gateway

1. **Single-Cert TLS (No SNI)**
   - `tls::serve_tls` uses one `ServerConfig` for all inbound TLS connections. Multi-tenant virtual hosting would require a `rustls::server::ResolvesServerCert` implementation keyed by SNI.
2. **HTTP/1.1 Only**
   - Both inbound TLS (ALPN `http/1.1`) and the outbound client pool speak HTTP/1.1. HTTP/2 multiplexing is not enabled.
3. **No Hot Config Reload or Multi-File Includes**
   - `gateway.toml` is loaded once at startup from a single file; route updates require restarting the gateway.
4. **No Metrics / OpenTelemetry Exporter**
   - Observability is currently structured `tracing` logs + `X-Request-Id` (no Prometheus `/metrics` endpoint or W3C `traceparent` spans).
5. **Streaming Response Body Timeout**
   - `request_timeout` bounds waiting for upstream response headers and handler completion; a stalled upstream response stream after headers have already been sent is not cut off by the middleware timeout.
6. **No Built-in Rate Limiting or Circuit Breaker**
   - Traffic shaping and upstream health checking/circuit breaking are left to upstream or future middleware.

### todo-api

1. **In-Memory Only**
   - Data is stored in `Arc<RwLock<Vec<Todo>>>` and resets on restart (intentional for a local test backend).
2. **Minimal Validation**
   - Only validates non-empty trimmed titles; no max length or persistence.

### Workspace / Tooling

1. **No CI Workflow**
   - `.github/workflows/` is not configured yet.
2. **No `LICENSE` File**
   - Repository does not include a license file.
