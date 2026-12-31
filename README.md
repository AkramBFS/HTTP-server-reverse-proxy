# Dev Gateway Reverse Proxy

A reverse proxy written in **Rust**, built on **Axum + Hyper**.

The Dev Gateway sits in front of any number of upstream services and provides streaming proxying, declarative routing, inbound/outbound TLS, WebSocket tunneling, retries, limits, and structured request logging.

---

## Key Features

- **Declarative routing** via `gateway.toml` (with environment variable fallback)
- **Inbound TLS termination** via `rustls` (PEM certificates or throwaway self-signed localhost certs, with graceful connection draining)
- **HTTPS upstreams** — `target = "https://..."` works out of the box with `webpki-roots` and automatic upstream `Host` rewriting (configurable per route via `preserve_host`)
- **Fully streaming HTTP proxying** — no request or response buffering
- **WebSocket tunneling** via `hyper::upgrade` (preserving `Upgrade` and `Connection: Upgrade`)
- **Retry & backoff** for confirmed bodyless, idempotent requests only (chunked bodies on `GET`/`DELETE` are never dropped)
- **Streaming request size limits (`413` JSON)** and **request timeouts (`504` JSON)**
- **RFC 9110 hop-by-hop header sanitization** (including headers nominated in `Connection`) and **correct `X-Forwarded-*` headers** (multi-line append-only `X-Forwarded-For`, `X-Forwarded-Host`, scheme-aware `X-Forwarded-Proto`)
- **Built-in gateway health endpoint** (`GET /_gateway/health`)
- **Request correlation IDs** (`X-Request-Id` reuse/generation, upstream propagation, response echo, and log inclusion)
- **Structured, low-noise logging** via `tracing` (one line per request, including `413` and `504` responses)
- **Deterministic, boundary-safe route matching** (longest-prefix wins)

---

## Tech Stack

| Layer            | Technology         |
|------------------|--------------------|
| Language         | Rust (2021 edition) |
| Web Framework    | Axum 0.7           |
| HTTP Runtime     | Hyper 1 / Hyper-util 0.1 |
| Async Runtime    | Tokio 1 (full)     |
| TLS              | rustls 0.23 (`ring`) + tokio-rustls + rustls-pemfile + rcgen |
| Outbound TLS     | hyper-rustls 0.27 (`webpki-roots`) |
| Serialization    | Serde / TOML       |
| Configuration    | TOML + dotenvy     |
| Logging          | Tracing / Tracing-subscriber (`env-filter`) |
| Testing          | Built-in Rust test harness (unit + integration) |

---

## Architecture Overview

```mermaid
graph TB
    Client[Client] --> Gateway[dev-gateway:8080]
    Gateway -->|Route: /api| API[Upstream API:8000]
    Gateway -->|Route: /| Frontend[Frontend:3000]

    subgraph Gateway [dev-gateway]
        TlsAccept[TLS Accept<br/>rustls + ring]
        Middleware[Middleware Stack<br/>Logging + X-Request-Id → BodyLimit → Timeout]
        Router[axum::Router<br/>/_gateway/health + fallback: proxy_handler]
        Proxy[Proxy Handler<br/>Route → Rewrite → Headers/Host → Forward]
        Forward[Streaming Forward<br/>HTTP/HTTPS via hyper-rustls<br/>Safe Retry Logic]
        Upgrade[WebSocket Upgrade<br/>Bidirectional Tunnel]
    end

    Client -.->|optional TLS| TlsAccept
    TlsAccept --> Middleware
    Middleware --> Router
    Router --> Proxy
    Proxy --> Forward
    Proxy --> Upgrade
```

**Main flow**: Request → `X-Request-Id` & logging → Streaming body limit → Request timeout → Route resolution → Path rewrite → `X-Forwarded-*` injection, hop-by-hop stripping & `Host` rewrite → Streaming forward (or `101` WebSocket tunnel) → Stream response back → Single-line structured log.

---

## Workspace Structure

```
http-server/
├── Cargo.toml                        # Workspace root
├── gateway.toml.example              # Declarative routing template
├── .gitignore                        # Ignores /target, .env, gateway.toml
├── crates/
│   ├── dev-gateway/                  # Reverse proxy gateway (main binary)
│   │   ├── Cargo.toml
│   │   ├── .env.example
│   │   ├── src/
│   │   │   ├── main.rs               # Server bootstrap, health endpoint, router
│   │   │   ├── config.rs             # GatewayConfig (TOML + env fallback + validation)
│   │   │   ├── errors.rs             # GatewayError -> JSON HTTP mapping
│   │   │   ├── client.rs             # Shared Hyper HTTP/HTTPS connection pool
│   │   │   ├── tls.rs                # rustls acceptor, HTTP/1.1 TLS loop, graceful drain
│   │   │   ├── routes/mod.rs         # Route matcher, path rewrite, upstream URI builder
│   │   │   ├── proxy/
│   │   │   │   ├── mod.rs            # GatewayState + proxy handler
│   │   │   │   ├── headers.rs        # Hop-by-hop, X-Forwarded-*, Host rewrite
│   │   │   │   ├── forward.rs        # Streaming forward, safe retries, error mapping
│   │   │   │   └── upgrade.rs        # WebSocket bidirectional tunneling
│   │   │   └── middleware/
│   │   │       ├── logging.rs        # X-Request-Id + single-line tracing logger
│   │   │       └── limits.rs         # Streaming body limit (413) + timeout (504)
│   │   └── tests/
│   │       ├── https_proxy.rs        # PEM + self-signed TLS integration tests
│   │       └── proxy_integration.rs  # End-to-end HTTP, WS, chunked, retry, limit tests
│   └── todo-api/                     # Test-only CRUD backend
│       ├── Cargo.toml
│       ├── .env.example
│       └── src/
│           ├── main.rs
│           ├── config.rs
│           ├── errors.rs
│           ├── handlers/
│           ├── models/
│           └── routes/
```

---

## Quick Start

### Prerequisites

- Rust 1.75+ (install via [rustup](https://rustup.rs/))

### 1. Start the test backend (`todo-api`)

`todo-api` mounts its endpoints under `/api/v1/todos` and `/health`. Run it on port `8000`:

```bash
SERVER_PORT=8000 cargo run -p todo-api
```

### 2. Start the gateway

Because `todo-api` expects the `/api` prefix intact, run `dev-gateway` with `STRIP_API_PREFIX=false` (or configure `strip_prefix = false` in `gateway.toml`):

```bash
STRIP_API_PREFIX=false cargo run -p dev-gateway
```

### 3. Test via the gateway

```bash
# Gateway self-health
curl http://127.0.0.1:8080/_gateway/health

# Proxied CRUD against todo-api
curl http://127.0.0.1:8080/api/v1/todos
curl -X POST http://127.0.0.1:8080/api/v1/todos \
  -H "Content-Type: application/json" \
  -d '{"title": "First task"}'
```

### 4. (Optional) Try HTTPS termination

For a zero-setup local HTTPS gateway, set `self_signed = true` in `gateway.toml`:

```toml
[server]
host = "127.0.0.1"
port = 8443

[server.tls]
self_signed = true   # generates a throwaway localhost cert at startup

[[routes]]
path = "/"
target = "http://127.0.0.1:3000"
strip_prefix = false
```

```bash
cargo run -p dev-gateway
curl -k https://127.0.0.1:8443/_gateway/health   # -k skips cert verification (dev only)
```

Any `target = "https://..."` upstream works out of the box — the gateway validates upstream certificates using `webpki-roots` and defaults `preserve_host = false` for `https://` targets (while defaulting `preserve_host = true` for `http://` targets so CSRF `Origin`/`Host` checks stay aligned).

---

## Services & Default Ports

| Service       | Default Port | Purpose                          |
|---------------|--------------|----------------------------------|
| dev-gateway   | 8080         | Reverse proxy entry point        |
| todo-api      | 3001         | Test-only CRUD backend           |
| Example API   | 8000         | Upstream API default target      |

All ports and hosts are configurable via `gateway.toml` or environment variables.

---

## Documentation

- [Architecture](docs/ARCHITECTURE.md) — System design, component diagram, data flow
- [Setup](docs/SETUP.md) — Detailed local environment setup
- [Configuration](docs/CONFIGURATION.md) — All config files, precedence, and validation rules
- [API Reference](docs/API_REFERENCE.md) — Gateway and `todo-api` endpoints
- [Modules](docs/MODULES.md) — Per-crate/module documentation
- [Testing](docs/TESTING.md) — Test inventory and verification commands
- [Contributing](docs/CONTRIBUTING.md) — Development workflow
- [Known Issues](docs/KNOWN_ISSUES.md) — Current limitations and future ideas

---

## License

No LICENSE file found in repository.
