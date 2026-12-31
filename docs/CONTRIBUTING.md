# Contributing

## Branching & Commits

| Convention | Example |
|------------|---------|
| Branch | `feat/add-websocket-support`, `fix/retry-logic`, `docs/update-readme` |
| Commit | `feat: add WebSocket tunneling`, `fix: preserve chunked bodies`, `docs: update config reference` |
| Prefixes | `feat`, `fix`, `docs`, `refactor`, `test`, `chore` |

---

## Code Style

```bash
# Format
cargo fmt --all

# Lint
cargo clippy --workspace --all-targets -- -D warnings
```

**Rust Edition**: 2021
**MSRV**: 1.75+

---

## Pull Request Checklist

1. Branch and commit focused changes.
2. Run locally before opening a PR:
   ```bash
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```
3. Update relevant docs in `docs/` and `README.md` when behavior or configuration changes.

---

## Reporting Issues

Use GitHub Issues and include:
- **Bug**: Steps to reproduce, expected vs. actual behavior, config, and logs (with `RUST_LOG=dev_gateway=debug`).
- **Feature**: Use case and proposed config/behavior.

---

## Dependencies

- Keep dependencies minimal and avoid duplicate major versions or duplicate crypto backends (stick to `ring` for `rustls`/`tokio-rustls`/`hyper-rustls`).
- Keep the codebase 100% safe Rust (no `unsafe`).
- Enable only needed feature flags on dependencies.

---

## Project Structure Conventions

| Crate | Type | Purpose |
|-------|------|---------|
| `dev-gateway` | Binary | Reverse proxy gateway |
| `todo-api` | Binary | Local test CRUD backend |
