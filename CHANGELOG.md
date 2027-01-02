# Changelog

All notable changes to this project are documented here. Format: [Keep a Changelog 1.1](https://keepachangelog.com/en/1.1.0/); versioning: Semantic Versioning. Newest first. Everything below is paper trading only; releases are tagged on `main`, nothing is deployed.

## [Unreleased]

### Added
- An alert can be deleted at its line on a chart of the paper terminal: click the label `ALERT ✕`. Labels of close lines stand side by side.
- The dashboard login works while the `bot` is stopped: `POST /api/login` also on the paper terminal (port 8086, same password and token, 5 wrong passwords a minute, 503 without `AUTH_PASSWORD_HASH`). The page asks the terminal only when the bot gives no answer, and pages that show the bot's data say so when it does not answer.
- Density screener of the paper terminal, off by default (`scan` of `config/terminal.yaml`): large resting orders over up to 100 Binance USD-M symbols, with age, touches and eaten or pulled. It sees the nearest 20 levels of a book, and the full book of an open symbol. `GET /api/tm/scan`, widget "Density screener".
- Trading alerts of the `bot`: position near its limit, daily loss near the kill limit, a venue slow for a while, no fills for long (config section `alerts`). They only inform.
- `pm_bot` (paper) carries its positions across restarts: per-market `inv`, cost basis and `cash` in the new table `pm_positions` (migration 031, written on every fill, restored on start), and the quote cancel reason `trend` for a side stopped by the trend guard (was `cap_or_band`).
- `demo_replay` binary: self-contained paper replay of 4 minutes of recorded BTCUSDT data (no database, network or Docker); runs the same input twice and a changed parameter once, and fails if the digests do not behave as expected.
- Strategy platform (`strategy-host`, port 8087): paper instances of market making, grid, pairs and CVD divergence, plus two probes. One file per instance in `config/strategies/`.
- Limits over all instances, a kill switch (breach or kill file) and a health gate for venue clocks and halted instruments.
- Restore after a restart: positions, orders, strategy state and statistics (migration 023).
- Statistics shared by live and replay: equity, exact P&L split, markouts after 5 and 30 s, result at retail fees.
- `replay` binary: a captured live run must give the same decisions; recorded days can be replayed per deposit and fee tier.
- `mm_parity` and the closed-loop comparison of the new `mm` with the old engine. The closed loop did not meet its tolerance on the number of orders (`research/f3_parity/REPORT.md`).
- `mm_pro` plugin (ladder, queue keeping, imbalance skew, toxic pull, perp hedge) and the fast-path instances `mm-eth-fast` and `mm-btc-fast` (requote on the touch, cancel-replace, order window per venue).
- Write-ahead journal of the orders of a step (optional, `journal:` in `config/strategies.yaml`), latency report of the order path (queue, decide, send, total) and closing-only restart of a killed instance that still holds a position.
- Strategy pages in the dashboard (`/strategies`, `/strategies/<id>`) and a control API on port 8087: stop, kill and kill-all with the login token, start, clear-kill and lifecycle with the PIN.
- Paper terminal (`terminal`, port 8086) with its own paper engine, and the market-data recorder (`platform`, port 8085).
- Lab (research, paper only; `research/lab/`, run as `python -m lab <cmd>`): hypothesis registry with frozen versions (migration 025), data layer over the recorded tables with a day-copy archive (`lab_archive`), event engine (rule 1 and 2 fills, fees per tier, funding, markouts, digest), setup features for order-flow ideas, and a replay runner for strategy plug-ins. Hypotheses H01-H14 and the pair scan S01 are registered and evaluated; none has an `evidence` verdict (H03, H06, H09 and H10 `negative`, the rest `no evidence`).
- Lab read API (`GET /api/lab/hypotheses`, `/api/lab/leaderboard`, `/api/lab/hypotheses/{id}`, login token, read-only) and the dashboard pages `/lab` and `/lab/<id>` with states for empty, stale, down and no API.
- Lab: hypotheses on hourly and daily bars with a calendar of US releases (migration 032), pair, signal and bar views, results by market regime, a status per hypothesis version with a forward check (migration 033), and drawdown, in-sample beside out-of-sample and excursion (MAE, MFE) views on `/lab/<id>`.
- Paper terminal: every manual position has a protecting stop on the server, with a default distance, that can be moved but not cancelled and comes back after a restart (`stop:` in `config/terminal.yaml`).
- Paper terminal: fill-or-kill and stop-limit orders, in the ticket, the API and the paper engine. An older terminal image cannot read stored orders of these two kinds.
- Paper terminal: alerts on a price, near a level, or when a big density stands near the price. The server keeps them (migration 034), each fires once until it is armed again, and the page shows a banner with an optional sound.
- Paper terminal: liquidity heatmap and drawings on the candle chart.
- Scripts that compress the order history of the strategy host without deleting a row, and code that reads both layouts (`scripts/ops/history/`). They are not applied to the running database.
- A `cargo audit` job in CI, and the drill and acceptance scripts of the strategy host (`research/f3_parity/`).

### Changed
- Services wait for the database and answer 503 on `/api/health` meanwhile. A run without one needs `MM_NO_DATABASE=1`.
- The top bar shows UNKNOWN when the bot does not report its state, instead of assuming RUNNING.
- The terminal asks again for a partial trade history.
- The strategy host no longer ends when it loses its database. It keeps running, cancels and kills as before, writes nothing without the host lock, refuses new orders and answers 503 on `/api/health` until the database is back.
- New plugin hypotheses in the lab use cross fills by default.

### Fixed
- The paper terminal stops on SIGTERM, so `docker stop` ends it at once instead of killing it after the grace period; `scripts/backup.sh` takes the size of a dump from the file system instead of reading the whole file.
- The bot never starts from a zero position when its fills cannot be loaded.
- Depth snapshots, open-interest polls and the instrument catalog share one pause after a 429 or 418 from Binance.
- F3 review fixes: a panic of an instance task now stores its kill, the host lock is watched and released with its connection, the purity test of plugins also scans the code they import, serde_json 1.0.157 (RustSec: audit 5 -> 2; running images keep the old build until rebuilt). The golden-window rerun of the `mm` port stays at 99.9981 % identical commands.
- Spot catalogs load compressed; the Binance one took longer than its timeout and kept the strategy host from starting.
- A retried database write no longer stores a fill, a refusal or an event of a strategy instance twice.
- A database call given up on no longer leaves a connection inside a transaction, where later writes returned success without being committed. Alarms are stored once, and a stop reports lost results only when no journal holds them.
- The warnings about stale books and divergent mids are limited to about one line per venue and minute. A killed instance no longer counts as running on the host panel.
- The spot feeds of Binance, Coinbase and Kraken count only disconnects in a row, end a silent socket and time out a connect or a depth snapshot that never completes.
- `pm_bot` (paper): a stored position whose market is not listed yet is kept, the jump guard sees across a quiet spell, rewards survive a restart, and a position in a resolved market is settled.

### Repository
- Superseded status notes removed from the repository. README now shows the `/strategies`, `/strategies/<id>` and `/lab` pages (`docs/img/`), the lab, and test counts from the current workspace; `CODE_OF_CONDUCT.md` added.
- Live database, not part of a migration: the `pf_book` retention window was raised from 30 to 180 days on 2026-12-16 (TimescaleDB job 1028) so the lab keeps enough recorded book data; `pf_bbo` stays at 30 days.

### Documentation
- README, architecture (section 13: runtime map, tables, clock rule), runbook (section 15: start and stop, every kill path, clearing a kill, reconcile mismatch, adding a plugin in five steps) and API index describe the strategy platform. The result of the 24 h exit run (F3-V04) is recorded: 24 h in one piece were not reached (longest 19.42 h); the owner accepted 56.6 h in sum over nine starts on 2027-01-01, with reservations (`docs/ARCHITECTURE.md` section 13.3). Three market maker instances were stopped by their 20 % drawdown guard.
- Strategy catalog: evidence column filled for the plugins built (`research/f3_plugins/REPORT.md`, `research/f3_parity/REPORT.md`). The five F3-00 addenda of BLUEPRINT are accepted (2027-01-01).
- Updated the README, added a local API index and refreshed the social preview and screenshot gallery from the running paper stack.
- Runbook and architecture: the strategy host without its database (section 15.7 and 13.1), the protecting stop and the new order types of the paper terminal (section 17 and 13).

## [0.3.0] - 2026-11-23

Sprint S1 "measure first" (2026-11-23).

### Added
- Realized P&L on every closing fill (`FillPnlTracker`), FIFO backfill script, arrival sequence `fills.seq` (migrations 013, 016).
- Markouts at 1/5/30/60 s (`fill_markouts`) and edge / adverse selection / inventory / fees attribution; `/api/history/markouts`, `/api/history/attribution`; P&L edge waterfall and Microstructure markout curve + adverse-share KPI.
- Market-data recorder: trades and top-20 books per venue (`md_trades`, `md_book`, migration 015).
- Data lifecycle: compression and retention policies, batched `order_events` prune (7 days), daily `pg_dump` backup service (migration 014, `scripts/backup.sh`).
- Halted / paused banners, disabled controls while halted, warm-up and minimum-sample states in the dashboard.

### Changed
- `cargo update`: RustSec advisories 21 -> 2 (both lockfile-only); pyo3 0.29.
- Empty cancel-all no longer writes CANCEL rows (R-32).
- README screenshots and banner re-shot from the running app.

## [0.2.0] - 2026-11-23

Hardening sprint and review fixes (2026-11-22 to 2026-11-23). State at the end: paper-ready, not live-ready (no testnet run, no 14-day paper stage, no backtest-live parity; paper fills are optimistic because there is no queue position). QA verdict paper-ready, CONDITIONAL (R-09 waiver pending); 377 tests passed at release-prep: `cargo test --workspace` 377 passed, clippy `-D warnings`, dashboard `tsc` / `next lint` / `next build` clean (`docs/QA.md`).

### Repository
- MIT licence (`LICENSE`, `Cargo.toml`, `dashboard/package.json`); Rust toolchain pinned to 1.96.0 in `rust-toolchain.toml` and CI.
- GitHub polish: README with banner, badges, highlights, architecture diagram and screenshot grid (`docs/img/`); `CONTRIBUTING.md`, `SECURITY.md`, issue and pull request templates, Dependabot config, CI workflow (`.github/`), gitleaks pre-commit hook.
- Release-prep audit: `cargo audit` (21 advisories recorded, G-2), restore drill, Lighthouse baseline; proposals for next steps.

### Added
- Migration `20260101000012_archive_tables`: `fills_archive` and `pnl_snapshots_archive` (created by hand on 2026-11-22 during the BTC paper-day cleanup) are now part of the schema; idempotent, a no-op on the existing database. Records of the cleanups in `docs/ops/`.
- `MM_MAX_CLOCK_DRIFT_MS` is passed through by `docker-compose.yml` to both bots; `.env.example` lists the optional `MM_TSDB_PORT`, `MM_REDIS_PORT`, `MM_DASHBOARD_PORT`, `MM_SYMBOL`, `MM_MAX_CLOCK_DRIFT_MS`.
- Release-prep paper-ready: release checklist with evidence (gitleaks clean, kill-switch dry-run, alert route test) and stage ledger.
- Operator runbook `docs/RUNBOOK.md`: first start, start/stop, every kill path, halted-state recovery, restart behaviour, secret rotation, what the bot does unattended. README gained Credentials, Configuration and Paper simplifications sections.
- Persistent kill switch (H-B16): a kill is written to the new `kill_state` table, survives restarts and is lifted only by `clear-kill` (`POST /api/control/clear-kill`, JWT + PIN; dashboard **Clear kill** button with PIN modal, H-F8). If the kill store cannot be read at boot, the bot starts halted (fail closed).
- Automatic kill triggers: all venues without market data for more than `risk.all_venues_down_kill_secs` (default 30 s) and clock drift above `MM_MAX_CLOCK_DRIFT_MS` (default 30000 ms) (H-B16, H-B19). Kill repeats cancel-all until every venue reports no open orders.
- Startup reconciliation: the bot refuses to quote while a venue holds an unknown open order, and re-checks on every resume (H-B17).
- Pre-trade price collar `risk.price_collar_bps` (default 50) and post-only cross protection (H-B15).
- Order event log `order_events` (`CREATED` before the venue call, then `ACK` / `REJECT` with reason / `CANCEL`) and venue-level client order ids with duplicate rejection (H-B18).
- Persisted risk baselines `risk_state` (day-start and peak equity) so daily loss and drawdown continue across restarts (H-B21).
- Capital-relative, pair-agnostic limits (H-B11): `risk.capital_usd`, `quoting.quote_notional_pct`, `risk.max_position_pct`, `risk.daily_loss_pct`, `risk.max_drawdown_pct`; sizes are derived from the live mid each cycle; `/api/config` appends a derived USD and base-unit block.
- Dashboard shows a risk-triggered halt with its reason and time (H-B12), current drawdown (H-B8), per-symbol history, P&L history endpoint `GET /api/history/pnl` and `GET /api/history/fills/today` (H-B1..H-B6, H-F7).
- Dashboard terminal rebuilt against the reference look (H-F1..H-F6): shared auth state, connection badge, print chart with fills and quote lines, Inventory / Regime / Quotes / P&L blocks, working Replay and Config pages, empty states.
- Integration tests of the order path (`crates/bot_core/tests/order_path_fault_injection.rs`, 8 tests) and a supervisor test suite (H-B22, H-Q1).

### Changed
- KILL no longer exits the process: feeds, API, P&L and persistence keep running so the dashboard shows the halted book (H-B0). SIGTERM stops gracefully without leaving a persisted kill.
- Pre-trade position check counts resting orders across venues and still allows the reducing side (H-B13); cancels are never gated by pre-trade checks (H-B14).
- Restore on restart carries inventory across UTC days and re-bases daily loss at UTC midnight; dead-venue mids drop out of the mark; signal windows use receive time (H-B17, H-B19).
- Kill path never waits on the database and never drops fills; kill/resume lifecycle moved into `bot_core::supervisor` with tests (H-B20, H-B22).
- Config keys: `quote_size_eth`, `max_position_eth`, `daily_loss_limit_usd` replaced by the capital-relative keys above; the old keys are rejected at startup with a clear error. Config also gained `risk.price_collar_bps`, `risk.all_venues_down_kill_secs`, `dashboard.allowed_origins`, `dashboard.allowed_hosts`.
- Compose publishes every host port on `127.0.0.1` only; Postgres, Redis and Grafana passwords are required (no defaults) and Redis runs with `requirepass` (H-S2).
- Header P&L / fill counters and TopBar layout fixes (H-F7, H-F9).

### Fixed
- Zero paper fills: the quoting engine never placed orders (H-B7); steady-state fills after the Coinbase trade-side error and constant re-centring were fixed (H-B7b).
- Spurious risk kills from zero-capital drawdown and mid=0 equity on startup (H-B9).
- Inventory skew sign: a long position now moves both quotes down; quotes are clamped to the touch (H-B10).
- BUY history rows rendered as SELL (side case mismatch); P&L waterfall sign and double-counted fees; BTC P&L curve polluted by an earlier run (archived) (H-F7, H-F9).
- False clock-drift halt caused by snapshot trades from Coinbase and Kraken (H-B19 follow-up).
- Login redirect loop and empty panels on the first dashboard builds (H-F1..H-F3).
- Modal focus trap and return focus (H-F9).

### Security
- Control plane locked down (H-S1): CORS origin allowlist, `Host` / `Origin` guard (403 for foreign hosts and origins on every route incl. `/ws`), boot-time rejection of a weak `JWT_SECRET` or `CONTROL_PIN` unless `MM_DEV_INSECURE=1` (never allowed with live mode), secrets moved from compose to the git-ignored `.env`, flag-first manual kill.
- Loopback-only ports and no default infrastructure credentials (H-S2); database, Redis and Grafana passwords rotated.
- Known: dev credentials (dashboard password, PIN, `MM_DEV_INSECURE=1`) may still be active locally until the owner rotates them (review item R-37).

### Known issues
- R-09 (P2): the router can see a Place before the venue's first book and reject it as stale (about 0.8 % of orders); a missing quote, no exposure.
- The bot API does not serve `/llms.txt` (the API is documented in `docs/RUNBOOK.md` section 12 instead); adding the endpoint needs a code task.
- No outbound alerts and no outside heartbeat; Prometheus has no bot metrics endpoint yet.
- Paper fills are optimistic (no queue position); no testnet run; live rollout gates open.
- Open P2/P3 review backlog: round 2 verification.

[Unreleased]: https://github.com/imnotkeril/MarketMaking/commits/develop
