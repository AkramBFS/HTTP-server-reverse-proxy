# API Reference

This workspace contains two binaries:

1. **dev-gateway** — Reverse proxy (exposes a reserved `/_gateway/health` probe and forwards all other traffic)
2. **todo-api** — Test CRUD backend (in-memory, used for local gateway development)

---

## dev-gateway

### Built-in Endpoint

#### `GET /_gateway/health`

Reports gateway liveness without contacting any upstream service.

**Response** (`200 OK`):
```json
{
  "status": "ok",
  "routes": 2,
  "scheme": "http"
}
```

### Proxy Behavior

| Aspect | Description |
|--------|-------------|
| **Base URL** | `http(s)://<bind_host>:<bind_port>` (default `http://127.0.0.1:8080`) |
| **Routing** | Defined in `gateway.toml` or env fallback; longest boundary-safe prefix wins |
| **Auth** | Pass-through to upstream |
| **Request size limit** | `max_body_bytes` (default 10 MB) → JSON `413` (enforced for both fixed `Content-Length` and streaming chunked bodies) |
| **Request timeout** | `request_timeout_secs` (default 30s) → JSON `504` |
| **Retries** | `retries.attempts` (default 3) for confirmed bodyless `GET`/`HEAD`/`OPTIONS`/`DELETE` requests |
| **WebSocket** | Full bidirectional tunneling via `Upgrade` + `Connection: Upgrade` |
| **Correlation ID** | Reuses incoming `X-Request-Id` or generates one; forwarded upstream and echoed on every response |

### Error Responses

All gateway-generated errors (including body-limit and timeout rejections) return JSON with `X-Request-Id`:

```json
{
  "error": "ERROR_CODE",
  "message": "Human-readable description"
}
```

| Condition | HTTP Status | Error Code |
|-----------|-------------|------------|
| No route matched | 502 | `BAD_GATEWAY` |
| Upstream connection refused / I/O failure | 502 | `BAD_GATEWAY` |
| Upstream or request timeout | 504 | `GATEWAY_TIMEOUT` |
| Request body exceeds `max_body_bytes` (fixed or chunked) | 413 | `PAYLOAD_TOO_LARGE` |
| Internal gateway error | 500 | `INTERNAL_SERVER_ERROR` |

**Source**: `crates/dev-gateway/src/errors.rs`, `crates/dev-gateway/src/middleware/limits.rs`, `crates/dev-gateway/src/proxy/forward.rs`

### Headers Managed by Gateway

| Header | Behavior |
|--------|----------|
| `Host` | Controlled per route by `preserve_host`: preserved by default on `http://` upstreams (keeping `Origin`/`Host` aligned for CSRF checks; ensure the gateway hostname is in upstream `ALLOWED_HOSTS`), and rewritten to the upstream authority by default on `https://` upstreams |
| `X-Forwarded-For` | Appends client IP (combining all existing `X-Forwarded-For` header lines) |
| `X-Forwarded-Host` | Preserves original client `Host` (or URI authority fallback) |
| `X-Forwarded-Proto` | Scheme-aware (`http` or `https` based on inbound TLS configuration) |
| `X-Request-Id` | Reuses valid incoming `X-Request-Id` or generates a unique ID; forwarded upstream and echoed on the response |

### Headers Stripped (Hop-by-Hop)

- Standard RFC 9110 hop-by-hop headers: `Connection`, `Keep-Alive`, `Proxy-Authenticate`, `Proxy-Authorization`, `TE`, `Trailers`, `Transfer-Encoding`, `Upgrade`
- Any additional headers listed inside `Connection: ...`
- During valid WebSocket/protocol upgrades (`Upgrade` + `Connection: upgrade`), `Upgrade` is kept and `Connection: Upgrade` is restored
- For chunked inbound requests without `Content-Length`, `Transfer-Encoding: chunked` is restored so Hyper preserves chunked request bodies on all methods (including `GET` and `HEAD`)

**Source**: `crates/dev-gateway/src/proxy/headers.rs`, `crates/dev-gateway/src/proxy/mod.rs`

---

## todo-api (Test Backend)

> Exists solely as a lightweight local test backend for the gateway.

### Base URL

```
http://<SERVER_HOST>:<SERVER_PORT>   (default: http://127.0.0.1:3001)
```

### Endpoints

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/health` | Health check |
| `GET` | `/api/v1/todos` | List all todos |
| `POST` | `/api/v1/todos` | Create todo |
| `GET` | `/api/v1/todos/:id` | Get todo by ID |
| `PUT` | `/api/v1/todos/:id` | Update todo |
| `DELETE` | `/api/v1/todos/:id` | Delete todo |

### `GET /health`

**Response** (`200 OK`):
```json
{
  "status": "healthy",
  "version": "0.1.0"
}
```

### `GET /api/v1/todos`

**Response** (`200 OK`):
```json
[
  { "id": 1, "title": "Learn Rust", "completed": false }
]
```

### `POST /api/v1/todos`

**Request Body**:
```json
{ "title": "New task" }
```

**Validation**: `title` is trimmed and must not be empty/whitespace. IDs are monotonic and not reused after deletion.

**Response** (`201 Created`):
```json
{ "id": 1, "title": "New task", "completed": false }
```

**Errors**:
- `400`: `{"error": "BAD_REQUEST", "message": "Task title must contain valid characters"}`

### `GET /api/v1/todos/:id`

**Response** (`200 OK`):
```json
{ "id": 1, "title": "New task", "completed": false }
```

**Errors**:
- `404`: `{"error": "NOT_FOUND", "message": "Todo record with ID 999 not found"}`

### `PUT /api/v1/todos/:id`

**Request Body** (all fields optional):
```json
{ "title": "Updated title", "completed": true }
```

**Validation**: If `title` is provided, it is trimmed and must not be empty/whitespace.

**Response** (`200 OK`):
```json
{ "id": 1, "title": "Updated title", "completed": true }
```

**Errors**:
- `400`: `{"error": "BAD_REQUEST", "message": "Updated title must not be empty"}`
- `404`: `{"error": "NOT_FOUND", "message": "Todo record with ID 999 not found"}`

### `DELETE /api/v1/todos/:id`

**Response** (`204 No Content`): No body.

**Errors**:
- `404`: `{"error": "NOT_FOUND", "message": "Todo record with ID 999 not found"}`

---

## Gateway → `todo-api` Integration Example

Because `todo-api` mounts its routes under `/api/v1/todos`, set `strip_prefix = false` when routing `/api` to `todo-api`:

```toml
[[routes]]
path = "/api"
target = "http://127.0.0.1:3001"
strip_prefix = false
```

| Client Request | Gateway Forwards To |
|----------------|---------------------|
| `GET /api/v1/todos` | `GET http://127.0.0.1:3001/api/v1/todos` |
| `POST /api/v1/todos` | `POST http://127.0.0.1:3001/api/v1/todos` |
| `GET /api/v1/todos/1` | `GET http://127.0.0.1:3001/api/v1/todos/1` |

Use `strip_prefix = true` for backends whose own routes do not include the `/api` prefix (e.g., `/api/v1/items` → `/v1/items`).
