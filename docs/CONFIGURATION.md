# Configuration Reference

This document covers all configuration surfaces in the workspace: TOML configuration, environment variables, precedence, and startup validation rules.

---

## Configuration Precedence (`dev-gateway`)

1. **`GATEWAY_CONFIG` environment variable** (highest — explicit path to a TOML file; fails if unreadable or invalid)
2. **`gateway.toml`** in the current working directory (if present)
3. **Environment variables** (`.env` loaded via `dotenvy` + process environment — legacy 2-route layout)
4. **Hardcoded defaults** (lowest)

> When a TOML file is loaded (via `GATEWAY_CONFIG` or `gateway.toml`), all settings come from that file (with hardcoded defaults for omitted sections); legacy env vars such as `GATEWAY_PORT` or `DJANGO_BACKEND_URL` are not merged into TOML mode.

For `todo-api`, only environment variables (`.env` + process env) and defaults apply.

---

## dev-gateway Configuration

### TOML Configuration (`gateway.toml`)

Unknown fields are rejected at startup (`#[serde(deny_unknown_fields)]`) so typos fail fast.

```toml
[server]
host = "127.0.0.1"              # IPv4, IPv6 (e.g. "::1"), or hostname (e.g. "localhost")
port = 8080                     # u16, default: 8080

# Optional inbound TLS termination (rustls + ring).
# Choose EITHER cert_path + key_path (with self_signed = false) OR self_signed = true alone.
# Relative paths resolve against the directory containing the TOML file.
# [server.tls]
# cert_path = "certs/dev.pem"
# key_path  = "certs/dev-key.pem"
# self_signed = false

[limits]
max_body_bytes = 10485760       # usize > 0, default: 10_485_760 (10 MB)
request_timeout_secs = 30       # u64 > 0, default: 30

[retries]
attempts = 3                    # usize >= 1, default: 3
backoff_ms = 50                 # u64 >= 0, default: 50

[[routes]]
path = "/api"                   # required: starts with '/', trailing '/' normalized
target = "http://127.0.0.1:8000"  # required: http:// or https:// URI with host, no query/fragment
strip_prefix = true             # bool, default: false
# preserve_host = true          # optional bool; defaults to true for http://, false for https://

[[routes]]
path = "/"
target = "http://127.0.0.1:3000"
strip_prefix = false
```

**Fields**:

| Section | Key | Type | Default | Notes |
|---------|-----|------|---------|-------|
| `server` | `host` | string | `"127.0.0.1"` | Bind IP or hostname |
| `server` | `port` | u16 | `8080` | Bind port |
| `server.tls` | `cert_path` | path | *unset* | PEM cert file (resolved relative to config dir) |
| `server.tls` | `key_path` | path | *unset* | PEM private key file (resolved relative to config dir) |
| `server.tls` | `self_signed` | bool | `false` | Throwaway self-signed cert (`localhost`, `127.0.0.1`, `::1`); cannot be combined with `cert_path`/`key_path` |
| `limits` | `max_body_bytes` | usize | `10_485_760` | Must be `> 0` |
| `limits` | `request_timeout_secs` | u64 | `30` | Must be `> 0` |
| `retries` | `attempts` | usize | `3` | Must be `>= 1` |
| `retries` | `backoff_ms` | u64 | `50` | Delay between retries in ms |
| `routes` (array) | `path` | string | *required* | Route prefix (`/`-prefixed, unique after trailing-slash normalization) |
| `routes` (array) | `target` | string | *required* | `http://` or `https://` base URL (no query or fragment) |
| `routes` (array) | `strip_prefix` | bool | `false` | Strip `path` before forwarding |
| `routes` (array) | `preserve_host` | bool | `true` (`http://`), `false` (`https://`) | Keep client `Host` header (when `true`, include the gateway hostname in upstream `ALLOWED_HOSTS`); rewrite to upstream authority when `false` |

### Environment Variable Fallback (when no TOML file is loaded)

| Variable | Default | Type | Description | Validation |
|----------|---------|------|-------------|------------|
| `GATEWAY_CONFIG` | *(none)* | path | Explicit path to TOML config | Non-empty; file must exist and parse |
| `GATEWAY_HOST` | `127.0.0.1` | string | Bind address (IP or hostname) | Non-empty |
| `GATEWAY_PORT` | `8080` | u16 | Bind port | Valid `u16` |
| `DJANGO_BACKEND_URL` | `http://127.0.0.1:8000` | URL | Upstream for `API_PREFIX` route | `http://` or `https://` with host |
| `NEXTJS_FRONTEND_URL` | `http://127.0.0.1:3000` | URL | Upstream for `/` route | `http://` or `https://` with host |
| `API_PREFIX` | `/api` | string | Path prefix for API route | Starts with `/`, trailing `/` normalized |
| `STRIP_API_PREFIX` | `true` | bool | Strip prefix when forwarding | `true`/`false` |
| `MAX_BODY_BYTES` | `10485760` | usize | Max request body (bytes) | `> 0` |
| `REQUEST_TIMEOUT_SECS` | `30` | u64 | Per-request timeout (seconds) | `> 0` |
| `RETRY_ATTEMPTS` | `3` | usize | Retry count for bodyless idempotent requests | `>= 1` |
| `RETRY_BACKOFF_MS` | `50` | u64 | Backoff between retries (ms) | `>= 0` |
| `TLS_CERT_PATH` | *(none)* | path | PEM cert for inbound TLS | Empty string ignored; file must exist |
| `TLS_KEY_PATH` | *(none)* | path | PEM key for inbound TLS | Empty string ignored; file must exist |
| `TLS_SELF_SIGNED` | `false` | bool | Generate throwaway localhost cert | Cannot combine with cert/key paths |
| `RUST_LOG` | `dev_gateway=info,axum=info` | filter | Tracing log filter | Standard `EnvFilter` syntax |

**Source**: `crates/dev-gateway/src/config.rs`

### Route Matching Rules

A route matches if:
- `route.path == "/"` (matches any path starting with `/`), or
- `request_path == route.path`, or
- `request_path.starts_with(route.path + "/")`

**Boundary-safe**: `/api` matches `/api`, `/api/`, and `/api/v1` — but **not** `/apiary` or `/api-websocket`. Longest prefix wins when multiple routes match.

**Source**: `crates/dev-gateway/src/routes/mod.rs`

### Startup Validation Rules

- `bind_host` must not be empty
- At least one route must be configured
- `max_body_bytes > 0`, `request_timeout_secs > 0`, `retry.attempts >= 1`
- Every route `path` must start with `/`, contain no `?`, `#`, or whitespace, and be unique (after normalizing trailing `/`)
- Every route `target` must parse as an `http://` or `https://` URI with an authority and no query string or fragment
- If TLS is configured, either `self_signed = true` alone (no paths) OR both `cert_path` and `key_path` (existing files) with `self_signed = false`
- Unknown TOML keys are rejected

---

## todo-api Configuration

| Variable | Default | Type | Description |
|----------|---------|------|-------------|
| `SERVER_HOST` | `127.0.0.1` | string | Bind address (IP or hostname) |
| `SERVER_PORT` | `3001` | u16 | Bind port |
| `APP_ENV` | `development` | string | Environment name (sets default tracing filter) |
| `RUST_LOG` | `todo_api=debug,axum=info` (dev) | filter | Overrides default log verbosity |

**Source**: `crates/todo-api/src/config.rs`

---

## Hardcoded Transport Defaults (`dev-gateway`)

| Setting | Value | Location |
|---------|-------|----------|
| HTTP client TCP keepalive | `60s` | `crates/dev-gateway/src/client.rs` |
| HTTP client connect timeout | `10s` | `crates/dev-gateway/src/client.rs` |
| HTTP client pool max idle/host | `32` | `crates/dev-gateway/src/client.rs` |
| HTTP client pool idle timeout | `60s` | `crates/dev-gateway/src/client.rs` |
| Inbound TLS handshake timeout | `10s` | `crates/dev-gateway/src/tls.rs` |
| Inbound TLS header read timeout | `10s` | `crates/dev-gateway/src/tls.rs` |
| Inbound TLS graceful drain timeout | `10s` | `crates/dev-gateway/src/tls.rs` |
| Inbound TLS `close_notify` timeout | `2s` | `crates/dev-gateway/src/tls.rs` |

---

## Config Files in Repo

| File | Purpose | Tracked? |
|------|---------|----------|
| `.env` | Local overrides (gitignored) | No |
| `gateway.toml` | Local TOML routing config (gitignored) | No |
| `gateway.toml.example` | Documented TOML template | Yes |
| `crates/dev-gateway/.env.example` | Documented gateway env template | Yes |
| `crates/todo-api/.env.example` | Documented `todo-api` env template | Yes |

---

## Example: Multi-Service `gateway.toml`

```toml
[server]
host = "0.0.0.0"
port = 8080

[limits]
max_body_bytes = 52428800      # 50 MB
request_timeout_secs = 60

[retries]
attempts = 5
backoff_ms = 100

[[routes]]
path = "/auth"
target = "http://auth-service:8081"
strip_prefix = true

[[routes]]
path = "/users"
target = "http://user-service:8082"
strip_prefix = true

[[routes]]
path = "/orders"
target = "http://order-service:8083"
strip_prefix = true

[[routes]]
path = "/"
target = "http://frontend:3000"
strip_prefix = false
```
