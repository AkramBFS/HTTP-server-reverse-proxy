# Testing

## Test Framework

- **Built-in Rust test harness** (`#[test]`, `#[tokio::test]`, `cargo test`)
- Co-located unit tests in `#[cfg(test)]` modules across both crates
- Black-box integration tests in `crates/dev-gateway/tests/` that launch the compiled `dev-gateway` binary against local mock upstreams (with RAII child-process and temp-directory cleanup)

---

## Running Tests

```bash
# All workspace tests (unit + integration)
cargo test --workspace

# Single crate
cargo test -p dev-gateway
cargo test -p todo-api

# Lint and formatting checks
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

---

## Test Inventory (30 Tests)

### `dev-gateway` Unit Tests (21)

| Module | Tests | Coverage |
|--------|-------|----------|
| `src/config.rs` | 5 | TOML defaults & path normalization, scheme-based `preserve_host` defaults & overrides, unknown-field rejection, duplicate routes / zero limits / bad schemes, TLS mutual exclusivity |
| `src/routes/mod.rs` | 4 | Boundary-aware matching, longest-prefix preference, prefix rewriting, upstream URI assembly (empty path + query + base path) |
| `src/proxy/headers.rs` | 6 | Upgrade detection (`Upgrade` + `Connection: upgrade`), RFC 9110 `Connection`-nominated header stripping, `Connection: Upgrade` restoration, multi-line `X-Forwarded-For`, `X-Forwarded-Proto` + URI authority `X-Forwarded-Host` fallback, upstream `Host` rewrite |
| `src/proxy/forward.rs` | 2 | Safe retry eligibility (allows empty idempotent; rejects POST, chunked, body-bearing, and invalid `Content-Length`) |
| `src/middleware/logging.rs` | 2 | Reuses valid incoming `X-Request-Id`; generates unique ID when absent or blank |
| `src/tls.rs` | 2 | Self-signed acceptor generation; rejects missing PEM paths when `self_signed = false` |

### `dev-gateway` Integration Tests (6)

| File | Test | Coverage |
|------|------|----------|
| `tests/https_proxy.rs` | `proxies_https_with_pem_cert_and_forwarded_proto` | PEM TLS termination, config-relative cert paths, `X-Forwarded-Proto: https`, `X-Request-Id`, HTTPS `/_gateway/health` |
| `tests/https_proxy.rs` | `proxies_https_with_self_signed_cert` | `self_signed = true` TLS termination and `X-Forwarded-Proto: https` |
| `tests/proxy_integration.rs` | `health_request_id_headers_prefix_stripping_and_chunked_bodies` | `/_gateway/health`, `X-Request-Id` generation & echo/forwarding, prefix stripping with query, default `http://` `preserve_host = true` (`Origin`/`Host` alignment) & explicit `preserve_host = false` rewrite, multi-line `X-Forwarded-For`, custom hop-by-hop stripping, chunked `DELETE` & chunked `GET` body preservation, fixed & chunked `413` JSON, `504` JSON timeout, unmatched `502` JSON |
| `tests/proxy_integration.rs` | `retries_bodyless_get_and_does_not_retry_post` | Flaky upstream fails 2x then succeeds on attempt 3 for `GET`; `POST` fails immediately after 1 attempt (`502`) |
| `tests/proxy_integration.rs` | `websocket_upgrade_preserves_connection_header_and_tunnels_bidirectionally` | Verifies upstream receives both `Upgrade: websocket` and `Connection: Upgrade`, returns `101`, and echoes bytes bidirectionally |
| `tests/proxy_integration.rs` | `binds_localhost_hostname_via_env_fallback` | Verifies `GATEWAY_HOST=localhost` binds and responds via env-var fallback |

### `todo-api` Unit Tests (3)

| Module | Tests | Coverage |
|--------|-------|----------|
| `src/routes/mod.rs` | 3 | `GET /health`, full CRUD lifecycle with title trimming and monotonic non-reused IDs, blank-title `400` validation |

---

## Coverage Summary

| Area | Status |
|------|--------|
| Config parsing & validation | Covered (unit + integration) |
| Route matching, rewriting & URI building | Covered (unit + integration) |
| Header sanitization, `Host` rewrite & `X-Forwarded-*` | Covered (unit + integration) |
| Streaming forward & chunked `GET`/`DELETE` bodies | Covered (unit + integration) |
| Body limits (`413` fixed & chunked) and timeouts (`504`) | Covered (integration) |
| Retry & backoff (GET vs POST) | Covered (integration) |
| WebSocket `101` bidirectional tunneling | Covered (integration) |
| Inbound TLS (PEM + self-signed) | Covered (unit + integration) |
| `/_gateway/health` & `X-Request-Id` | Covered (unit + integration) |
| `todo-api` CRUD & validation | Covered (unit) |
| Outbound HTTPS upstream verification | Relies on `hyper-rustls` + `webpki-roots` (not mocked against a public CA in offline tests) |
