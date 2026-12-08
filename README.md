<p align="center"><img src="docs/img/social-preview.png" alt="MarketMaking features: order-flow terminal, cross-venue arbitrage and Polymarket paper trading" width="900"></p>

<h1 align="center">MarketMaking</h1>
<p align="center"><b>Real-time market-data terminal and paper execution engine</b><br>
Inspect order flow, simulate fills, and replay the events behind each trade.</p>

<p align="center">
  <a href="#screenshots"><b>Screenshots</b></a> &nbsp;&middot;&nbsp;
  <a href="#quickstart">Quickstart</a> &nbsp;&middot;&nbsp;
  <a href="docs/RUNBOOK.md">Docs</a> &nbsp;&middot;&nbsp;
  <a href="llms.txt">API reference</a> &nbsp;&middot;&nbsp;
  <a href="CHANGELOG.md">Changelog</a>
</p>

<p align="center">
  <a href="https://github.com/imnotkeril/MarketMaking/actions/workflows/ci.yml"><img src="https://github.com/imnotkeril/MarketMaking/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/release-v0.3.0-blue" alt="Release v0.3.0">
  <img src="https://img.shields.io/badge/tests-852%20passing-brightgreen" alt="852 Rust tests passing locally">
  <img src="https://img.shields.io/badge/License-MIT-yellow" alt="License: MIT">
  <img src="https://img.shields.io/badge/Rust-stable-orange?logo=rust&logoColor=white" alt="Rust">
  <img src="https://img.shields.io/badge/Next.js-14-black?logo=nextdotjs&logoColor=white" alt="Next.js 14">
  <img src="https://img.shields.io/badge/mode-paper%20only-yellow" alt="paper only">
</p>

<p align="center">
  <a href="#screenshots"><img src="docs/img/terminal.png" alt="Paper trading workspace with linked charts, market depth, trade tape and footprint" width="900"></a>
</p>

> Runs locally against public market data. Orders are simulated. The fill model assumes front-of-queue execution, so displayed performance can overstate achievable fills and returns.

## Try it

Start with the [local quickstart](#quickstart), then open [the terminal](http://localhost:3300/terminal). Inspect market depth, recent trades and footprint bars. Open Replay to explore a recorded paper session.

## Highlights

- **Market data through execution.** Public WebSockets from Binance, Coinbase and Kraken drive market-making engines for ETH/USDT and BTC/USDT.
- **Order-flow workspace.** Depth ladder, trade tape, footprint, volume profile and cumulative delta alongside linked charts.
- **Playback and attribution.** Inspect simulated fills, post-fill markouts, and P&L components such as spread, fees and adverse selection.
- **Risk and recovery.** Inventory limits and stale-data guards protect the paper engine. A persistent kill state survives service restarts.

## Architecture
```mermaid
flowchart LR
  V["Binance / Coinbase / Kraken<br/>public WS"] --> B["bot_core<br/>signals, regime, quoting, risk"]
  B <--> P["paper venue<br/>fill model"]
  B --> T[("TimescaleDB")]
  B --> A["dashboard_api<br/>REST + msgpack WS"]
  A --> D["Next.js terminal<br/>:3300"]
  B --> M["Prometheus / Grafana"]
  V --> R["Market-data recorder"] --> T
  T --> A
```
One bot process per pair (`bot` for ETH/USDT, `bot-btc` for BTC/USDT) serves its own API; both share one TimescaleDB and every row carries its `symbol`. Full detail: [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Screenshots

Captured at 1920×1080 on December 8, 2026 from the local Docker stack. Market feeds are public. Orders and balances are simulated.

| | |
|---|---|
| ![Trading workspace: Linked charts, market depth, trade tape and footprint.](docs/img/terminal.png) | ![Market maker: ETH/USDT paper execution, inventory and venue activity.](docs/img/live-eth.png) |
| **Trading workspace.** Linked charts, market depth, trade tape and footprint. | **Market maker.** ETH/USDT paper execution, inventory and venue activity. |
| ![Microstructure: Order flow, venue divergence and post-fill markouts.](docs/img/microstructure.png) | ![P&L attribution: Spread, inventory, adverse selection and fees.](docs/img/pnl.png) |
| **Microstructure.** Order flow, venue divergence and post-fill markouts. | **P&L attribution.** Spread, inventory, adverse selection and fees. |
| ![Session replay: Review a recorded session with signals and simulated fills.](docs/img/replay.png) | ![Session analytics: Paper performance, fills and risk over time.](docs/img/analytics.png) |
| **Session replay.** Review a recorded session with signals and simulated fills. | **Session analytics.** Paper performance, fills and risk over time. |
| ![Perpetual screener: Ranked instruments, volume and market activity.](docs/img/screener.png) | ![Cross-venue monitor: Basis, funding and paper activity across venues.](docs/img/arbitrage.png) |
| **Perpetual screener.** Ranked instruments, volume and market activity. | **Cross-venue monitor.** Basis, funding and paper activity across venues. |
| ![Market-data recorder: Recorder status, stream coverage and instrument catalog.](docs/img/data.png) | ![Prediction markets: Market quotes and paper fills.](docs/img/polymarket.png) |
| **Market-data recorder.** Recorder status, stream coverage and instrument catalog. | **Prediction markets.** Market quotes and paper fills. |
| ![Trade journal: Closed paper trades, fees, P&L and excursion metrics.](docs/img/journal.png) | ![Order-event audit: Recorded events across the paper order lifecycle.](docs/img/audit.png) |
| **Trade journal.** Closed paper trades, fees, P&L and excursion metrics. | **Order-event audit.** Recorded events across the paper order lifecycle. |
| ![BTC market maker: The independent BTC/USDT paper engine and its venue feeds.](docs/img/live-btc.png) | ![Strategy research: Recorded-data experiments and execution diagnostics.](docs/img/research.png) |
| **BTC market maker.** The independent BTC/USDT paper engine and its venue feeds. | **Strategy research.** Recorded-data experiments and execution diagnostics. |

### Feature details

The focused Order Flow views use a custom workspace layout. The market data and recorded results come from the same local paper stack.

| | |
|---|---|
| ![Footprint and depth: Bid × ask cells, volume profile, cumulative delta, open interest and order-book depth.](docs/img/terminal-footprint.png) | ![Cluster search: Find unusually large recorded bars by volume or absolute delta and inspect matching prices.](docs/img/terminal-clusters.png) |
| **Footprint and depth.** Bid × ask cells, volume profile, cumulative delta, open interest and order-book depth. | **Cluster search.** Find unusually large recorded bars by volume or absolute delta and inspect matching prices. |
| ![Position sizing and tape filters: The calculator shows size, stop loss and reward-to-risk while the tape filters small prints.](docs/img/terminal-position-sizing.png) | ![Trade review: Inspect an individual paper round trip, its note editor and grouped session results.](docs/img/journal-review.png) |
| **Position sizing and tape filters.** The calculator shows size, stop loss and reward-to-risk while the tape filters small prints. | **Trade review.** Inspect an individual paper round trip, its note editor and grouped session results. |
| ![Maker fee-tier matrix: Compare passive quoting results by instrument, maker fee and execution assumption.](docs/img/research-fee-matrix.png) | ![System health: Inspect component status, feed quality and resource usage.](docs/img/health.png) |
| **Maker fee-tier matrix.** Compare passive quoting results by instrument, maker fee and execution assumption. | **System health.** Inspect component status, feed quality and resource usage. |

## Quickstart

Requires Docker with Compose v2 (Windows 11, macOS or Linux). Building the images compiles the Rust workspace and the dashboard (several minutes the first time). Running `hash_password` below also needs a Rust toolchain (`rust-toolchain.toml`).

1. Copy `.env.example` to `.env`. Set a unique `JWT_SECRET`, `CONTROL_PIN` and the three service passwords.
2. Generate the dashboard password hash with the command below and set `AUTH_PASSWORD_HASH` in `.env`. Wrap the hash in single quotes so Compose preserves the dollar signs.
3. Validate the configuration, start the stack and check the services.

```bash
docker compose config --quiet
docker compose up -d --build
docker compose ps
curl -fsS http://localhost:8080/api/health
curl -fsS http://localhost:8081/api/health
```

Then open http://localhost:3300 and log in with the password you hashed. Day-to-day operation (start/stop,
kill, clear-kill, restart behaviour, password rotation): [`docs/RUNBOOK.md`](docs/RUNBOOK.md).

| Service | URL |
|---|---|
| Dashboard | http://localhost:3300 (`MM_DASHBOARD_PORT`) |
| ETH bot API / WS | http://localhost:8080 · ws://localhost:8080/ws |
| BTC bot API / WS | http://localhost:8081 · ws://localhost:8081/ws |
| TimescaleDB | 127.0.0.1:5434 (`MM_TSDB_PORT`) |
| Redis | 127.0.0.1:6380 (`MM_REDIS_PORT`, requires `REDIS_PASSWORD`) |
| Prometheus / Grafana | http://localhost:9090 · http://localhost:3001 |

**Credentials.** Every host port is published on `127.0.0.1` only. Compose has no
default infrastructure passwords. Set `POSTGRES_PASSWORD`, `REDIS_PASSWORD` and `GRAFANA_PASSWORD` before starting Compose. Use the [runbook](docs/RUNBOOK.md) to rotate credentials on an existing stack.

The bot refuses to boot with a weak `JWT_SECRET` (under 32 bytes or a known dev value) or
`CONTROL_PIN` (under 6 characters, one repeated character, trivial sequence). `MM_DEV_INSECURE=1` in `.env`
overrides that check for **local paper development only** (loud WARN, rejected with `execution.mode: live`);
remove it, and use a real password, PIN and secret, before anyone else can reach the stack.

Set the shell variable `MM_DASHBOARD_PASSWORD` to your chosen password, then generate its Argon2 hash:

```bash
cargo run -p bot_core --bin hash_password -- "$MM_DASHBOARD_PASSWORD"
```

PAUSE / UNPAUSE / KILL / Clear kill in the top bar ask for `CONTROL_PIN`. KILL cancels all
paper orders and halts quoting; the process, data feeds, API and persistence stay
up so the dashboard keeps showing the halted book. A kill is stored in the database and
survives a restart; only **Clear kill** (or `POST /api/control/clear-kill`) resumes trading. Automatic
kills: daily loss, max drawdown, all venues down, clock drift, startup reconcile mismatch,
unreadable kill store. Details and when not to clear: [`docs/RUNBOOK.md`](docs/RUNBOOK.md).

Rebuild one service after a change:

```bash
docker compose up -d --build --no-deps dashboard
```

## Testing

On December 8, `cargo test --workspace --locked` passed 852 tests locally. See the [CI workflow](.github/workflows/ci.yml) for automated checks.

```bash
# Rust workspace
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings   # pedantic is deny

# Dashboard
cd dashboard
npm ci
npx tsc --noEmit && npx next lint && npm run build
```

Dashboard dev server against the running bots: put `NEXT_PUBLIC_DATA_MODE=live` in
`dashboard/.env.development.local` and run `npx next dev -p 3310` inside `dashboard/`
(without it the dashboard runs on an in-browser mock feed).

The WS message contract lives in two places that must stay in sync:
`crates/dashboard_api/src/serializers.rs` ↔ `dashboard/types/index.ts`.

## Environment variables

| Variables | Purpose |
|---|---|
| `AUTH_PASSWORD_HASH`, `JWT_SECRET`, `CONTROL_PIN` | Dashboard sign-in, session signing and protected controls |
| `POSTGRES_USER`, `POSTGRES_DB`, `POSTGRES_PASSWORD`, `REDIS_PASSWORD`, `GRAFANA_PASSWORD` | Local service configuration |
| `DATABASE_URL`, `REDIS_URL`, `RUST_LOG` | Connection and logging settings |
| `MM_DASHBOARD_PORT`, `MM_TSDB_PORT`, `MM_REDIS_PORT` | Optional Compose host-port overrides |

Copy the [environment example](.env.example) and keep the resulting `.env` local.

## Configuration

`config/config.yaml` (mounted read-only into the bots; change it and restart the bot). Risk limits are fractions of
`risk.capital_usd` (default 10000 per pair): `quoting.quote_notional_pct` 0.05, `risk.max_position_pct` 0.50,
`risk.daily_loss_pct` 0.03, `risk.max_drawdown_pct` 0.20, plus `risk.price_collar_bps` 50 and
`risk.all_venues_down_kill_secs` 30. Base-unit sizes are derived from the live mid each cycle, so the same file serves any pair.
The old `*_eth` / `daily_loss_limit_usd` keys are rejected at startup with a clear error.
`dashboard.allowed_origins` / `allowed_hosts` must list the URL you open the dashboard from.

## How a paper fill happens

Each quoting cycle (default 500 ms, scaled by regime) the engine places a bid and an
ask around the cross-venue mid (`quoting.base_spread_bps`, skewed by inventory).
The paper venue fills a resting order when a real trade on that venue prints
through our price (sell aggressor at or below our bid, buy aggressor at or above
our ask), at our quoted price, with the configured maker fee. It assumes we are
always at the front of the queue — an optimistic simplification, documented in
`config/config.yaml`.

## Paper trading limits

The paper fill model assumes front-of-queue execution and omits market impact. Live exchange execution has not been validated. The paper stack uses public market data and requires no exchange credentials.

## Features by workflow

| Workflow | Capabilities |
|---|---|
| **Configure the workspace** | Drag and resize widgets, save layouts, link chart symbols, and remap paper-order hotkeys. |
| **Read order flow** | DOM ladder, depth density and iceberg indications, trade tape with aggregation and size filters, footprint, volume profile, cumulative volume delta, open interest and historical cluster search. |
| **Plan and manage paper orders** | Position sizing from entry, stop and target, order presets, positions, order log and fills, daily loss and profit locks. |
| **Inspect market making** | ETH/USDT and BTC/USDT engines, simulated fills, session replay, P&L attribution, inventory and post-fill markouts. |
| **Review trades** | Round trips, fees, maximum favorable and adverse excursions, tags and notes, grouped results by setup and time, CSV export. |
| **Compare markets and run research** | Perpetual screener, basis and funding monitor, Polymarket paper simulation, signal diagnostics, fill-model comparisons and maker fee-tier matrix. |
| **Monitor operations** | Recorder coverage, instrument catalog, service health, audit events and persistent paper risk controls. |

## Docs

- `docs/SPEC.md` — requirements and acceptance criteria
- `docs/ARCHITECTURE.md` — components, channels, ADRs, schema
- `docs/RUNBOOK.md` — operator guide: start/stop, kill paths, clear-kill, restart, rotation
- `docs/QA.md`, `docs/REVIEW.md` — QA report (paper-ready verdict) and adversarial review
- `CHANGELOG.md` — what changed
- `docs/plan.md` — build plan and hardening sprint
- `docs/STATE.md` — progress log
- `MM_BOT_V2.md` — original technical brief
- `docs/RELEASE.md`, `docs/ROLLOUT.md` — release checklist and stage ledger
- `STATUS.md`, `LIVE_TRADING.md` — superseded/historical, kept for reference

## Project structure
```
crates/shared_core    types, venue clients, paper venue
crates/bot_core       signals, regime, quoting, risk, persistence (binary mm_bot)
crates/dashboard_api  Axum REST + WS
dashboard/            Next.js terminal
migrations/           TimescaleDB schema
config/               config.yaml
docs/                 spec, architecture, runbook, QA, release, screenshots
python/               regime model training (optional)
```

## Deployment

Run locally with Docker Compose. TimescaleDB and Redis persist data in Docker volumes. See the [runbook](docs/RUNBOOK.md) for startup, backups and recovery.

## Security
Paper only, no exchange keys, all host ports bound to `127.0.0.1`, no secrets in the repo (`.env` is git-ignored, `.env.example` lists names). The bot refuses to boot with a weak secret or PIN. Policy and reporting: [`SECURITY.md`](SECURITY.md).

## Contributing
Notes for changes and pull requests: [`CONTRIBUTING.md`](CONTRIBUTING.md).

## License
MIT, see [LICENSE](LICENSE).
