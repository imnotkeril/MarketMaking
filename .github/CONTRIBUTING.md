# Contributing

This is a personal, paper-trading market-making project. Small, focused fixes are easiest to merge; anything that touches order placement, risk limits or the kill switch needs a test and a note in `docs/RUNBOOK.md` when operator behaviour changes.

## Setup
```bash
# Rust workspace
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# Dashboard
cd dashboard && npm ci && npx tsc --noEmit && npx next lint && npm run build
```
Copy `.env.example` to `.env` to run the Docker stack (`docker compose up -d --build`). Never commit `.env*` files, keys or database dumps.

## Pull requests
- Branch from `develop`; one topic per pull request.
- Add or update a test for every behaviour change.
- Clippy (pedantic is deny), tests, `tsc`, `next lint` and the dashboard build must pass; CI runs the same commands.
- Paper only: do not add exchange keys, do not enable `execution.mode: live`, do not make live venue calls.
- The WebSocket contract lives in two files that change together: `crates/dashboard_api/src/serializers.rs` and `dashboard/types/index.ts`.

## Reporting problems
Use the issue templates. For security problems follow [`SECURITY.md`](SECURITY.md) instead of opening a public issue.

By taking part you agree to the [Code of Conduct](CODE_OF_CONDUCT.md).
