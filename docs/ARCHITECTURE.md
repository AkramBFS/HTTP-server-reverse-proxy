# Architecture

## System Overview

This repository is a **Cargo workspace** containing two independent binaries:

1. **`dev-gateway`** — A reverse proxy for local and development traffic
2. **`todo-api`** — A minimal in-memory CRUD API used as a test backend

The gateway makes no assumptions about upstream technology. Routing is declarative via `gateway.toml` or environment variables.

---

## Component Diagram

```mermaid
graph TB
    Client[HTTP/HTTPS Client] --> Gateway[dev-gateway:8080]

    subgraph Gateway [dev-gateway]
        TlsAccept[TLS Accept<br/>tls::serve_tls<br/>rustls + ring]
        Logging[Middleware: log_requests<br/>X-Request-Id + tracing::info!]
        BodyLimit[Middleware: body_limit<br/>Content-Length + Limited stream]
        Timeout[Middleware: request_timeout<br/>tokio::time::timeout → 504 JSON]
        Router[axum::Router<br/>/_gateway/health + fallback]
        Proxy[Proxy Handler<br/>proxy::proxy_handler]
        Routes[Route Resolver<br/>routes::resolve_route<br/>routes::build_upstream_uri]
        Headers[Header Sanitizer<br/>strip_hop_by_hop<br/>inject_forwarded_headers<br/>rewrite_host_header]
        Forward[Streaming Forward<br/>forward::forward_request<br/>HTTPS via hyper-rustls]
        Upgrade[WS Upgrade<br/>upgrade::handle_upgrade]
        ClientPool[Shared HTTP/HTTPS Client<br/>client::build_client]
        State[GatewayState<br/>Arc<GatewayConfig> + Arc<HttpClient> + scheme]
    end

    TlsAccept --> Logging
    Logging --> BodyLimit
    BodyLimit --> Timeout
    Timeout --> Router
    Router --> Proxy
    Proxy --> Routes
    Proxy --> Headers
    Proxy --> Forward
    Proxy --> Upgrade
    Proxy --> State
    State --> ClientPool

    Gateway -->|Route: /api| API[Upstream API:8000]
    Gateway -->|Route: /| Frontend[Frontend:3000]
```

---

## Request Flow (Sequence)

```mermaid
sequenceDiagram
    participant C as Client
    participant L as Logging + X-Request-Id
    participant B as BodyLimit + Timeout
    participant P as Proxy Handler
    participant H as Headers
    participant F as Forwarder
    participant U as Upstream

    C->>L: HTTP Request
    L->>L: Reuse or generate X-Request-Id
    L->>B: Forward request
    B->>B: Enforce Content-Length & wrap body in Limited
    B->>P: Bounded by request_timeout_secs
    P->>P: Resolve route, rewrite path, build upstream URI
    P->>P: Detect Upgrade + chunked + retry eligibility
    P->>H: inject_forwarded_headers (captures original Host)
    P->>H: strip_hop_by_hop (Connection tokens) + rewrite_host_header

    alt WebSocket Upgrade (101)
        P->>F: forward_request(allow_retry=false)
        F->>U: Stream upgrade request (Upgrade + Connection: Upgrade)
        U-->>F: 101 Switching Protocols + OnUpgrade
        P->>U: handle_upgrade(client_up, server_up)
        U-->>C: 101 + Bidirectional tunnel
    else Regular HTTP
        P->>F: forward_request(allow_retry=safe_bodyless)
        F->>U: Stream request (HTTP/1.1)
        U-->>F: Stream response
        F-->>P: Response (or 413/502/504 JSON error)
        P->>H: strip_hop_by_hop(resp_headers, false)
        P-->>B: Response
    end

    B-->>L: Response (or 413/504 JSON)
    L->>L: Attach X-Request-Id + tracing::info!
    L-->>C: Response
```

---

## Modules & Responsibilities

| Module | File | Responsibility |
|--------|------|----------------|
| **Bootstrap** | `main.rs` | Config load → tracing init → client pool → optional TLS → router (`/_gateway/health` + fallback) → hostname/IP bind → serve |
| **Config** | `config.rs` | Load/validate `GatewayConfig` (`GATEWAY_CONFIG` → `gateway.toml` → env → defaults); strict `deny_unknown_fields` |
| **TLS Server** | `tls.rs` | Build `rustls` (`ring`, ALPN `http/1.1`) acceptor; HTTP/1.1 accept loop with handshake/header timeouts, graceful drain, bounded `close_notify` |
| **Client Pool** | `client.rs` | Shared `hyper_util::client::legacy::Client` over `hyper-rustls` (`http://` and `https://`, `webpki-roots`) with keepalive & idle pooling |
| **Route Resolution** | `routes/mod.rs` | Boundary-safe longest-prefix matching, prefix stripping, and RFC-compliant upstream URI construction |
| **Proxy Handler** | `proxy/mod.rs` | Orchestrate route → URI → framing/upgrade checks → headers/Host → forward/upgrade → response cleanup |
| **Header Logic** | `proxy/headers.rs` | RFC 9110 hop-by-hop + `Connection`-token stripping, `Connection: Upgrade` preservation, multi-line `X-Forwarded-For`, `X-Forwarded-Host`, scheme-aware `X-Forwarded-Proto`, upstream `Host` rewrite |
| **Streaming Forward** | `proxy/forward.rs` | HTTP/1.1 streaming forward; safe retry for confirmed bodyless idempotent requests; error classification (`LengthLimitError` → 413, `TimedOut` → 504, I/O → 502) |
| **WebSocket Upgrade** | `proxy/upgrade.rs` | Pair client and upstream `OnUpgrade` futures into a `tokio::io::copy_bidirectional` task |
| **Errors** | `errors.rs` | `GatewayError` enum → consistent JSON `{"error","message"}` responses (`413`/`500`/`502`/`504`) |
| **Logging & Request ID** | `middleware/logging.rs` | Outermost `from_fn` middleware: `X-Request-Id` propagation/generation and single-line `tracing::info!` logging |
| **Limits & Timeout** | `middleware/limits.rs` | Upfront + streaming `Limited` body limit (`413` JSON) and `tokio::time::timeout` (`504` JSON) |
| **`todo-api`** | `crates/todo-api/src/` | In-memory CRUD backend (`Arc<RwLock<Vec<Todo>>>` + monotonic `AtomicU64` IDs) with `/health` and `/api/v1/todos` |

---

## Key Architectural Decisions

### 1. Streaming Over Buffering
Request and response bodies are never buffered into memory. `middleware/limits.rs` checks `Content-Length` upfront and wraps the body in `http_body_util::Limited` so chunked uploads enforce `max_body_bytes` incrementally as chunks flow through.

### 2. Chunked Framing Safety Before Hop-by-Hop Stripping
`proxy/mod.rs` checks upgrade intent, `Transfer-Encoding` presence, and `is_retryable_request` **before** `strip_hop_by_hop` removes `Transfer-Encoding`. Confirmed bodyless idempotent requests (`Transfer-Encoding` absent, absent or single `Content-Length: 0`, and `body.size_hint().exact() == Some(0)`) may retry; chunked requests never enter the retry path, and `Transfer-Encoding: chunked` is restored when needed so Hyper's HTTP/1.1 client preserves bodies on `GET`/`HEAD` as well.

### 3. Consistent JSON Error Envelope via Axum Middlewares
Replacing `tower-http`'s `RequestBodyLimitLayer` and `TimeoutLayer` with `axum::middleware::from_fn_with_state` functions ensures `413` and `504` rejections share the exact `GatewayError` JSON format, receive `X-Request-Id`, and pass through the outermost `log_requests` middleware.

### 4. Per-Route `Host` Handling & Forwarded Metadata
`inject_forwarded_headers` runs before any `Host` rewrite so the client's original `Host` (or URI authority fallback) is always preserved in `X-Forwarded-Host`. Each route defaults `preserve_host = true` for `http://` targets (keeping client `Origin`/`Host` aligned for CSRF validation) and `preserve_host = false` for `https://` targets (rewriting `Host` to the upstream authority to match TLS SNI). Either can be overridden explicitly per route in `gateway.toml`.

---

## Security & Robustness Notes

- **RFC 9110 hop-by-hop stripping**: Strips standard hop-by-hop headers and any custom header tokens nominated in `Connection`.
- **Append-only `X-Forwarded-For`**: Combines all existing `X-Forwarded-For` header lines and appends the peer IP.
- **Scheme-aware `X-Forwarded-Proto`**: Reflects whether inbound TLS is enabled (`https` vs `http`).
- **Outbound TLS validation**: `hyper-rustls` validates upstream certificates against `webpki-roots`.
- **Inbound TLS hardening**: `ring`-only `rustls`, HTTP/1.1 ALPN, 10s handshake timeout, 10s header read timeout, bounded 10s graceful drain, and 2s `close_notify` timeout.
- **Strict startup validation**: Unknown TOML keys, duplicate routes, zero limits/timeouts, invalid schemes, and ambiguous TLS settings fail fast at startup.
