# Documentation Index

This directory contains technical documentation for the Dev Gateway workspace.

---

## Quick Links

| Document | Description |
|----------|-------------|
| [Architecture](ARCHITECTURE.md) | System design, component diagram, data flow, key decisions |
| [Setup](SETUP.md) | Local development environment, step-by-step run guide |
| [Configuration](CONFIGURATION.md) | Config files, env vars, precedence, validation rules |
| [API Reference](API_REFERENCE.md) | Gateway endpoints, headers, error responses, and `todo-api` CRUD |
| [Modules](MODULES.md) | Per-file/module reference with public APIs and usage |
| [Testing](TESTING.md) | Unit + integration test inventory and how to run tests |
| [Contributing](CONTRIBUTING.md) | Branching, commits, PR process, code style |
| [Known Issues](KNOWN_ISSUES.md) | Remaining limitations and planned enhancements |

---

## Project Overview

**Dev Gateway** — Reverse proxy written in Rust (Axum + Hyper).

**Workspace**: Two binaries in a Cargo workspace:
- `dev-gateway` — Reverse proxy gateway
- `todo-api` — Test-only in-memory CRUD backend

**Key Features**:
- Declarative routing (`gateway.toml` + env fallback) with strict startup validation
- Optional inbound TLS termination (PEM or self-signed) + outbound HTTPS upstreams
- Fully streaming proxy (no request or response buffering)
- WebSocket tunneling (`Upgrade` + `Connection: Upgrade`)
- Safe retry/backoff for confirmed bodyless idempotent requests
- Streaming body size limits (`413` JSON) and timeouts (`504` JSON)
- Built-in `/_gateway/health` endpoint and `X-Request-Id` correlation
- Correct header handling (`X-Forwarded-*`, upstream `Host` rewrite, RFC 9110 hop-by-hop stripping)
- Boundary-safe, longest-prefix route matching

---

## Getting Started

```bash
# 1. Build
cargo build --workspace

# 2. Start test backend on port 8000
SERVER_PORT=8000 cargo run -p todo-api

# 3. Start gateway (new terminal, keeping /api prefix for todo-api)
STRIP_API_PREFIX=false cargo run -p dev-gateway

# 4. Test
curl http://127.0.0.1:8080/_gateway/health
curl http://127.0.0.1:8080/api/v1/todos
```

See [Setup](SETUP.md) for detailed instructions.

---

## Architecture at a Glance

```mermaid
graph LR
    Client[Client] --> GW[dev-gateway:8080]
    GW -->|/api| API[API:8000]
    GW -->|/| FE[Frontend:3000]

    subgraph GW [dev-gateway]
        MW[Middleware<br/>Logging/ID → Limit → Timeout]
        Router[/_gateway/health + Proxy]
        Forward[Streaming Forward]
        WS[WS Upgrade]
    end
```

See [Architecture](ARCHITECTURE.md) for full diagrams and design rationale.

---

## Testing

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

See [Testing](TESTING.md) for the full test inventory.
