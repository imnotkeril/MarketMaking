# Release prep - v0.2.0 (paper-ready, local only) - H-P1

Date: 2026-11-23 (stack clock 2026-11-22 20:3x-20:4x UTC) · Branch: `develop` · Router: finance/trading-live step 9 · Lead: devops.
Scope: **paper-ready**. Nothing is pushed, tagged, deployed or switched to live. The project is NOT live-ready; stage ledger in `docs/ROLLOUT.md` (Stage 1 paper current, live stages NOT STARTED).

## Verdict
Paper-ready release v0.2.0 prepared locally. All checks below pass except the gaps listed at the end (none blocks a paper run; several block any live stage). QA verdict inherited from `docs/QA.md`: paper-ready, CONDITIONAL (open: R-09 P2, waiver pending the user, QA section 12).

## Checklist (evidence)

### 1. Build, lint, tests
- [x] `cargo test --workspace` (docker `rust:1-bookworm`, `CARGO_TARGET_DIR=/t`, Kaspersky fallback): **377 passed, 0 failed, 0 ignored** (bot_core 288, order_path_fault_injection 8, dashboard_api 39, control_auth 6, shared_core 36). Exit 0.
- [x] `cargo clippy --workspace --all-targets -- -D warnings` on the host toolchain (rustc 1.96.0, the project's pin): Finished, exit 0, no warnings.
  - Note: the same command inside `rust:1-bookworm` (floating tag, rustc stable 1.100.0) exits 101: 2 new-lint errors in `shared_core` tests ("used `assert!` to check that a value is empty") and 2 unused-dependency warnings (`futures-util`, `serde_json` in `shared_core`). Toolchain drift, not a regression of this release (Gap G-3).
- [x] Dashboard: `npx tsc --noEmit` exit 0, `npx next lint` "No ESLint warnings or errors", `npm run build` succeeded (First Load JS shared 87.6 kB).
- [x] `docs/QA.md` exists for this release line with no open P0/P1 (open: R-09 P2 and the QA-audit A-02 waiver decision).

### 2. Environment
- [x] `.env.example` is complete: added the optional, commented `MM_TSDB_PORT`, `MM_REDIS_PORT`, `MM_DASHBOARD_PORT`, `MM_SYMBOL`, `MM_MAX_CLOCK_DRIFT_MS`. Names and placeholders only. Exchange keys (`BINANCE_*`, `COINBASE_*`, `KRAKEN_*`) stay commented and unset.
- [x] `docker-compose.yml` now passes `MM_MAX_CLOCK_DRIFT_MS: ${MM_MAX_CLOCK_DRIFT_MS:-}` to both bots; empty falls back to the 30000 ms default (`crates/bot_core/src/monitors.rs:53-57`: an empty value fails to parse and is filtered). Verified in the rebuilt container: variable empty, both bots `halted:false`.
- [x] `.gitignore` covers `.env`; `git ls-files | grep -iE '\.env|\.pem|\.key|id_rsa'` returns only `.env.example`.

### 3. Secrets scan (G9)
- [x] gitleaks `zricethezav/gitleaks:v8.21.2` (`detect --source /repo --redact -v`, Docker, repo mounted): **67 commits scanned, "no leaks found"**, 0 findings.
- [x] `node scripts/secrets-scan.mjs --project . --history` (coding-brain), run before and after the release edits: "255 tracked files, 7 env values from 2 untracked env file(s) [.env, dashboard/.env.development.local] (+history), 0 hit(s)", exit 0.
- [x] Local `.env` and `dashboard/.env.development.local` are untracked and git-ignored.
- [x] Dependency audit: `npm audit --omit=dev` reports 5 vulnerabilities (1 moderate, 3 high, 1 critical): mostly `next` 14.x advisories (DoS, cache poisoning, SSRF in rewrites/server actions, XSS with CSP nonces, RCE on Windows-hosted servers) plus `nanoid`, `source-map-js`, `fflate`. Recorded as G-1, not fixed here (a Next.js major upgrade is a dependency-upgrade task outside this step's `owns`). The dashboard is published on 127.0.0.1 only.
- [x] `cargo audit` (A-01, run 2026-11-23 in Docker `rust:1-bookworm`, repo mounted read-only, `cargo install cargo-audit --locked`): **cargo-audit 0.23.0**, RustSec advisory DB fetched fresh from GitHub at run time (**1561 advisories** loaded; newest advisory seen dated 2026-11-20), scanned `Cargo.lock` (412 crates). Result: **21 vulnerabilities found (exit 1) plus 5 allowed warnings**. Nothing was upgraded here (dependency upgrades are outside this step); see G-2.
  - Vulnerabilities by crate (all have patched versions, lock-wide, reachability from the bots NOT assessed): `quinn-proto` 0.11.14 x7 (RUSTSEC-2026-0524, -0340 [7.5 high], -0338, -0342, -0185 [7.5 high], -0339, -0523; fix >=0.11.19), `rustls` 0.23.40 x4 (RUSTSEC-2026-0348, -0346, -0285, -0349; fix >=0.23.46), `pyo3` 0.23.5 x2 (RUSTSEC-2026-0177, RUSTSEC-2025-0020; fix >=0.29.0), `crossbeam-epoch` 0.9.18 (RUSTSEC-2026-0204; >=0.9.20), `libsqlite3-sys` 0.30.1 (RUSTSEC-2026-0459, 6.8 medium; >=0.39.0), `quinn-udp` 0.5.14 (RUSTSEC-2026-0538; >=0.5.16), `rkyv` 0.7.46 (RUSTSEC-2026-0235; >=0.8.17), `rsa` 0.9.10 (RUSTSEC-2023-0071 Marvin, 5.9 medium; >=0.10.0), `rustls-webpki` 0.103.13 (RUSTSEC-2026-0382; >=0.103.16), `url` 2.5.8 (RUSTSEC-2026-0592; >=2.5.9), `webpki-roots` 1.0.7 (RUSTSEC-2026-0381; >=1.0.10).
  - Warnings (5, not counted as vulnerabilities): `chrono` 0.4.45 unmaintained (RUSTSEC-2026-0543, no fix), `anyhow` 1.0.102 unsound (RUSTSEC-2026-0190; >=1.0.103), `event-listener` 5.4.1 unsound (RUSTSEC-2026-0221; >=5.4.2), `tokio` 1.52.3 unsound (RUSTSEC-2026-0386; >=1.53.3), `spin` 0.9.8 yanked.
  - **After S1-O05 (2026-11-23, same audit setup, after `cargo update` + pyo3 0.23 -> 0.29): 2 vulnerabilities + 1 warning (was 21 + 5).** Fixed by one semver-compatible `cargo update` (quinn-proto, quinn-udp, rustls, rustls-webpki, url, webpki-roots, crossbeam-epoch; rkyv dropped out of the lock; anyhow, event-listener, tokio, spin warnings gone) and a `pyo3` bump to 0.29.3 (`Python::with_gil` renamed `Python::attach` in `classifier.rs`, `ml` feature kept; `cargo check`/`clippy -D warnings` on `--features ml`: compiles; clippy with `ml` reports one pre-existing doc-backticks pedantic lint on line 1 of `classifier.rs`, not touched). Remaining:
    - `rsa` 0.9.10 RUSTSEC-2023-0071 (Marvin, medium, no patched release) and `libsqlite3-sys` 0.30.1 RUSTSEC-2026-0459: lock-file phantoms. They enter `Cargo.lock` only via `sqlx` -> `sqlx-mysql` / `sqlx-sqlite` (referenced by `sqlx-macros-core`); `cargo tree --workspace --all-features --target all -i rsa` and `-i libsqlite3-sys` print nothing, i.e. never compiled or linked (we enable only `postgres`). Cargo cannot prune them via feature flags; accepted false positive, ignore in `cargo audit` with a justification (`audit.toml`) or move to `sqlx` without the dep when upstream drops it.
    - `chrono` 0.4.45 RUSTSEC-2026-0543 unmaintained (warning, no fix); accepted, revisit if a maintained release or `time` migration is planned.
- [x] Licenses: `license-check.mjs --project dashboard`: prod 173 packages - ok 173, review 0, block 0 (dev: 1 review, 0 block, informational). Rust crate licences were not scanned (no tool on the host, G-2); the workspace itself is `Proprietary`.

### 4. Live keys swap plan
- [x] n/a for this release: no live keys exist and none may be added. Needed later, by the user only: exchange keys trade-only, no withdrawal, IP allowlist, separate testnet/live keys, in the host environment only (`.env.example` lists the names), build with `--features live`, `execution.mode: live`. None of this was done.

### 5. Legal, SEO/GEO/AIO
- [x] n/a: local operator tool, not a public site. `/llms.txt` is not served by the bot (known from H-D1; a code task).

### 6. Perf / a11y (A-03)
- [x] Lighthouse 12.8.2 (`npx lighthouse@12 http://localhost:3300/login --only-categories=performance,accessibility,best-practices`, headless Chrome, default mobile profile with simulated throttling, 2026-11-23, local Docker dashboard). **Only the login page was audited: the rest of the app sits behind the login, which an unauthenticated Lighthouse run cannot pass.** Scores: **performance 88, accessibility 96, best-practices 75**. Metrics: FCP 2.2 s, LCP 3.6 s, TBT 40 ms, CLS 0, Speed Index 2.2 s, TTI 5.2 s.
- Failed audits worth knowing: accessibility `color-contrast`; best-practices `is-on-https` (5 insecure requests; expected on a loopback http stack), `font-size` (11.96% legible text, small terminal-style type), `errors-in-console`; performance `render-blocking-resources` (est. 1.4 s), `unused-javascript` (277 KiB), `uses-text-compression` (163 KiB), `unminified-javascript` (65 KiB), `legacy-javascript` (59 KiB). Compression findings are partly a property of serving from a local container, not measured behind a CDN or proxy.
- Baseline bundle size from the release build (section 1): First Load JS shared by all routes 87.6 kB (`npm run build`); per-route numbers were not re-captured.
- Not covered: the authenticated terminal pages (needs an authenticated Lighthouse or Playwright run). Not blocking for a paper-only local stack; revisit before any remote exposure.

### 7. Error and observability basics
- [x] Health: `GET :8080/api/health` and `:8081/api/health` return `status ok`, `halted`, `mode`, `halt_reason`; Prometheus (`:9090`) and Grafana (`:3001`) are in compose, all on loopback.
- [x] Module inserts `error-monitoring` (Sentry DSN) and `notifications` (Telegram bot, email domain): not applicable to a paper release, nothing configured (G-4).
- [x] **Alert route test (paper)**, 2026-11-22 20:34 UTC, ETH bot. The kill fired `CRITICAL System "Control action via dashboard: KILL"` and the clear-kill fired `CRITICAL System "Control action via dashboard: CLEAR-KILL (trading resuming)"`. Both are visible (a) through the REST route `GET /api/history/alerts?limit=5` (JWT), the KILL alert in the first answer after the kill, and (b) in the `alerts` table (`ts` 20:34:53.53 and 20:34:55.97); venue StaleData WARNINGs appear in the same feed. Result: alerts reach the dashboard route and the database. **There is no outbound channel (Telegram/email/webhook): gap for live (G10), see G-4.**

### 8. README, CHANGELOG, version
- [x] README quickstart and RUNBOOK commands were walked in H-D1 (14 commands, clean clone); here only the final stack rebuild (section 11) was re-run.
- [x] Version bumped to **0.2.0**: `Cargo.toml` `[workspace.package]` (the three crates inherit it; `Cargo.lock` updated for them), `dashboard/package.json`, `dashboard/package-lock.json`. `CHANGELOG.md`: `## [Unreleased]` is empty, new `## [0.2.0] - 2026-11-23`, plus the H-P1 additions.
- [x] Stale root docs (now in `docs/archive/`): `STATUS.md` replaced by a short pointer (README, RUNBOOK, STATE, QA, REVIEW, RELEASE, ROLLOUT, CHANGELOG); `LIVE_TRADING.md` kept with a "HISTORICAL / NOT CURRENT" banner (it documents the gated, unvalidated `live` feature).

### 9. Database, backup, rollback
- [x] Migration `migrations/20260101000012_archive_tables.{up,down}.sql`: `CREATE TABLE IF NOT EXISTS` for `fills_archive` and `pnl_snapshots_archive` (+ index), shapes taken from `\d` of the hand-made tables. Applied on the rebuilt stack: `_sqlx_migrations` shows `20260101000012 archive tables success=t`; `fills_archive` still 3276 rows (no-op on existing data). The down migration drops both tables (destructive, on purpose only).
- [x] Cleanup records in `docs/ops/`: `archive-btc-fills-2026-11-22.sql` (new; marked already applied, do not re-run; reconstructed from the archived rows because the original statement was not saved) and the existing `archive-btc-pnl-snapshots-2026-11-22.sql`.
- [x] Backup/restore command is in `docs/RUNBOOK.md` (pg_dump inside the container, then `docker compose cp`; PowerShell redirection corrupts binary output).
- [x] **Restore drill (A-02), 2026-11-23**: `pg_dump -Fc` of the live TimescaleDB (2.32.1 on PostgreSQL 16.16), 79,579,562 bytes (75.9 MB), copied out with `docker compose cp`. Restored into a throwaway container `mm-restore-test` (same image `timescale/timescaledb:latest-pg16`, no volume, no published port, throwaway password) with `SELECT timescaledb_pre_restore();`, `pg_restore --no-owner`, `SELECT timescaledb_post_restore();`: **no errors**, 6 hypertables present, `_sqlx_migrations` last row `20260101000012 success=t`. The live DB and volume were only read; the throwaway container was removed afterwards. Row counts (the live stack keeps writing, so "before cutoff" compares rows with `ts < 2026-11-22 22:11:00 UTC`, which were all in the dump):

| Table | Live now | Restored | Live, ts before cutoff | Restored, ts before cutoff |
|---|---|---|---|---|
| fills | 14035 | 14019 | 14016 | 14016 |
| order_events | 793243 | 790834 | 788004 | 788004 |
| pnl_snapshots | 14668 | 14640 | 14604 | 14604 |
| alerts | 27095 | 27059 | 27008 | 27008 |
| fills_archive | 3276 | 3276 | n/a | n/a |
| pnl_snapshots_archive | 945 | 945 | n/a | n/a |
| _sqlx_migrations | 12 | 12 | n/a | n/a |

  The project has no `orders` table; order history is `order_events`. Dated rows match exactly; the "now" differences are rows written between the dump and the count. Restore steps are now in `docs/RUNBOOK.md` (G-5 narrowed to "no scheduled backup").
- [x] Rollback of this release: it is local and unpushed; reset or revert on `develop` before any push, then `docker compose up -d --build` to return to the previous code. The only schema change is additive and idempotent.

### 10. Kill-switch dry-run on paper (router step 9)
ETH bot (`:8080`), paper, 2026-11-22 20:34 UTC, JWT from `POST /api/login`, PIN from the local dev config (values not recorded):

| Step | Observed |
|---|---|
| Before | `status ok`, `halted false`, `mode Running` |
| `POST /api/control/kill` at 20:34:53.285 | `{"ok":true,"mode":"Killed"}`, HTTP round trip 0.21 s |
| Cancel | log: `kill: every venue reports 0 open orders pass=1`; `post-stop cancel sweep done elapsed_ms=43 outcome=Flat{passes:1}`; `kill switch active: trading halted, all orders cancelled` |
| +1.3 s | `halted true`, `mode Killed`, `halt_reason "manual kill (dashboard)"` |
| `POST /api/control/clear-kill` at 20:34:55.7 | `{"ok":true,"mode":"Running","message":"Kill cleared ..."}`, 0.22 s |
| +3 s | `halted false`, `mode Running`; `kill_state` rows 0 |

The BTC bot was not touched (kill state is per symbol). Persistence across a restart, wrong-PIN refusal and the BTC restart restore were drilled in QA (`docs/QA.md` section 5) and not repeated.

### 11. Final stack rebuild
Versions and a migration changed, so `docker compose up -d --build` was run once (no `down -v`, volumes kept): exit 0; bots and dashboard recreated, timescaledb/redis/prometheus/grafana untouched. After boot:
- [x] `GET :8080/api/health` and `:8081/api/health`: `status ok`, `halted false`, `mode Running`.
- [x] Migration 012 applied (section 9); `kill_state` 0 rows; fills flowing in the 5 minutes after boot: ETH/USDT 4 fills (last 20:39:49 UTC), BTC/USDT 3 fills (last 20:38:29 UTC).

### 12. Local commit and tag
- [x] Local commits on `develop` only, nothing pushed. ship-local step 6 suggests a local annotated tag `vX.Y.Z`; this is a paper-ready prep, not a shipped release, so **no tag was created**; the user decides (commands below).

## Gaps

| # | Gap | Impact | Next |
|---|---|---|---|
| G-1 | `npm audit --omit=dev`: 5 vulns (1 critical, 3 high) in next 14.x, nanoid, source-map-js, fflate | Dashboard is loopback-only; matters before any remote exposure | dependency-upgrade task (Next.js major), user decision |
| G-2 | `cargo audit` (Docker): 21 vulns + 5 warnings before S1-O05, now 2 vulns + 1 warning after `cargo update` and pyo3 0.29; remaining `rsa` (RUSTSEC-2023-0071) and `libsqlite3-sys` (RUSTSEC-2026-0459) are lock-only phantoms from sqlx-mysql/sqlite, not compiled (`cargo tree -i` empty); `chrono` unmaintained; Rust licence scan still not done | Not reachable in the build; bots only read public market data over TLS | Add `cargo audit` (with documented ignores for the two phantoms) / `cargo-deny` to CI (list in section 3) |
| G-3 | Toolchain and images not pinned: `rust-toolchain.toml` says `stable`, `Dockerfile.bot` uses floating `rust:1-bookworm`, `timescale/timescaledb:latest-pg16`, `prom/prometheus`, `grafana/grafana`; stable 1.100.0 fails `clippy -D warnings` on 2 `shared_core` tests | Reproducibility | pin channel to 1.96.0, pin image tags, fix the 2 lints (outside H-P1 owns) |
| G-4 | No outbound alert channel (Telegram/email/webhook): alerts only go to the `alerts` table, `/api/history/alerts` and the dashboard | G10 "alert routes tested end-to-end" cannot be met; an unattended halt is silent | build the notifications module, then test end to end |
| G-5 | Restore drill passed (section 9); no scheduled backup | Data loss on volume loss | schedule a dump |
| G-6 | Host hardening: containers run as root (no `USER` in `Dockerfile.bot` or `dashboard/Dockerfile`), no CI, no gitleaks pre-commit hook or CI job (G9), no log/disk limits in compose, clock is the Docker VM's (about -9 s offset known) | Acceptable for a local paper stack; required for a live host | devops, before live |
| G-7 | Dev credentials active on the owner's machine: PIN `000000`, dashboard password `admin`, `MM_DEV_INSECURE=1` in the local `.env` (REVIEW R-37) | Anyone with local access and a login token can kill / clear-kill | user: rotate per RUNBOOK section 7, drop the flag |
| G-8 | Key permissions checklist the USER performs (trade-only, no withdrawal, IP allowlist, separate testnet/live keys) not started; no keys exist | Required before Stage 2 | user |
| G-9 | 14-day paper stage, G0 strategy evidence, G4, G7, G11 open | Live blocked by design | `docs/ROLLOUT.md` |

## Only the user can do
1. Decide the R-09 waiver (QA A-02), whether to start the 14-day paper clock, and sign the risk-limits table (ROLLOUT).
2. Rotate PIN, password and JWT secret; remove `MM_DEV_INSECURE` (RUNBOOK section 7).
3. Decide on the Next.js upgrade (G-1) and an outbound alert channel (G-4).
4. If and when going live: create exchange keys (trade-only, no withdrawal, IP allowlist) and give an explicit yes per stage.

## Needs the user's explicit yes (none of it was done)
- [ ] tag `v0.2.0` locally: `git tag -a v0.2.0 -m "v0.2.0"`
- [ ] push `develop` (and the tag) to a remote / create a remote repo: `git push origin develop v0.2.0`
- [ ] open a PR `develop` -> `main`
- [ ] any deploy, any live stage, any limit raise
