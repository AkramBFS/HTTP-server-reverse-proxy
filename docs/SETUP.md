# Local Setup Guide

## Prerequisites

| Tool | Version | Notes |
|------|---------|-------|
| Rust | 1.75+ | Install via `rustup` |
| Cargo | Bundled with Rust | Workspace commands use `cargo` |

No external services (database, Redis, etc.) are required — `dev-gateway` proxies to any configured upstream, and `todo-api` uses thread-safe in-memory storage.

---

## Quick Start

```bash
# 1. Enter repo and build workspace
cd http-server
cargo build --workspace

# 2. Start test backend (todo-api on :8000)
SERVER_PORT=8000 cargo run -p todo-api

# 3. In another terminal, start gateway keeping /api intact for todo-api
STRIP_API_PREFIX=false cargo run -p dev-gateway

# 4. Verify gateway health and proxied CRUD
curl http://127.0.0.1:8080/_gateway/health
curl http://127.0.0.1:8080/api/v1/todos
curl -X POST http://127.0.0.1:8080/api/v1/todos \
  -H "Content-Type: application/json" \
  -d '{"title": "Learn Rust"}'
```

> **Why `STRIP_API_PREFIX=false` for `todo-api`?** `todo-api` mounts its endpoints under `/api/v1/todos`. With `strip_prefix = true` (the default for backends mounted at `/v1/...`), `/api/v1/todos` is rewritten to `/v1/todos`, which returns `404` from `todo-api`.

---

## Detailed Steps

### 1. Build the Workspace

```bash
cargo build --workspace
```

### 2. Configure the Gateway (Optional)

Configuration precedence:

1. **`GATEWAY_CONFIG` env var** → explicit TOML path
2. **`gateway.toml`** in the working directory
3. **Environment variables** (`.env` + process env; see [CONFIGURATION.md](CONFIGURATION.md))
4. **Hardcoded defaults**

**Option A: TOML (recommended)**

```bash
cp gateway.toml.example gateway.toml
# Edit gateway.toml to match your upstreams (gateway.toml is gitignored)
```

**Option B: Environment variables**

```bash
export GATEWAY_HOST=127.0.0.1   # IPv4, IPv6, or hostname like "localhost"
export GATEWAY_PORT=8080
export DJANGO_BACKEND_URL=http://127.0.0.1:3001
export NEXTJS_FRONTEND_URL=http://127.0.0.1:3000
export API_PREFIX=/api
export STRIP_API_PREFIX=false
```

### 3. Run the Test Backend (`todo-api`)

```bash
# Default: 127.0.0.1:3001
cargo run -p todo-api

# Custom port
SERVER_PORT=8000 cargo run -p todo-api
```

Environment variables (template in `crates/todo-api/.env.example`):

| Variable | Default | Description |
|----------|---------|-------------|
| `SERVER_HOST` | `127.0.0.1` | Bind IP or hostname |
| `SERVER_PORT` | `3001` | Port |
| `APP_ENV` | `development` | Sets default log verbosity |

### 4. Run the Gateway

```bash
cargo run -p dev-gateway
```

Template in `crates/dev-gateway/.env.example`. Set `RUST_LOG=dev_gateway=debug` for route-resolution debug logs alongside the default single-line `info` request log.

---

## Common Issues

### Port Already in Use
```
Failed to bind TCP listener on 127.0.0.1:8080: Address already in use
```
**Fix**: Change `server.port` / `GATEWAY_PORT` or stop the conflicting process.

### No Route Matched (502)
```json
{"error":"BAD_GATEWAY","message":"No route matched path /foo"}
```
**Fix**: Add a matching `[[routes]]` entry in `gateway.toml` (or include a fallback `/` route).

### Upstream Connection Refused (502)
```json
{"error":"BAD_GATEWAY","message":"Upstream connection refused: ..."}
```
**Fix**: Ensure the upstream server is running on the configured host and port.

### Payload Too Large (413)
```json
{"error":"PAYLOAD_TOO_LARGE","message":"Request body exceeds limit of 10485760 bytes"}
```
**Fix**: Increase `limits.max_body_bytes` / `MAX_BODY_BYTES`.

### Gateway Timeout (504)
```json
{"error":"GATEWAY_TIMEOUT","message":"Request timed out after 30s"}
```
**Fix**: Increase `limits.request_timeout_secs` / `REQUEST_TIMEOUT_SECS` or check upstream latency.

---

## Development Checks

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

---

## Windows Notes

- All commands run in PowerShell or `cmd.exe` (use `$env:VAR="value"` in PowerShell).
- `.env` is loaded automatically via `dotenvy` and is gitignored.
- Inbound TLS sends a bounded `close_notify` on connection drop for compatibility with Windows Schannel (`curl.exe`).
