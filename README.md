<p align="center"><img src="docs/img/hero-banner.png" alt="MarketMaking: order-flow terminal, live market making and microstructure analytics" width="900"></p>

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
  <img src="https://img.shields.io/badge/tests-1722%20passing-brightgreen" alt="1722 Rust tests passing locally">
  <img src="https://img.shields.io/badge/License-MIT-yellow" alt="License: MIT">
  <img src="https://img.shields.io/badge/Rust-stable-orange?logo=rust&logoColor=white" alt="Rust">
  <img src="https://img.shields.io/badge/Next.js-14-black?logo=nextdotjs&logoColor=white" alt="Next.js 14">
  <img src="https://img.shields.io/badge/mode-paper%20only-yellow" alt="paper only">
</p>

<p align="center">
  <a href="#screenshots"><img src="docs/img/terminal.png" alt="Paper trading workspace with linked charts, market depth, trade tape and footprint" width="900"></a>
</p>

> Runs locally against public market data. Orders are simulated, and simulated results do not show what real trading would earn. The two fill models and their limits: [how a paper fill happens](#how-a-paper-fill-happens).

## Try it

Start with the [local quickstart](#quickstart), then open [the terminal](http://localhost:3300/terminal). Inspect market depth, recent trades and footprint bars. Open Replay to explore a recorded paper session.

## Highlights

- **Market data through execution.** Public WebSockets from Binance, Coinbase and Kraken drive market-making engines for ETH/USDT and BTC/USDT.
- **Strategy platform.** One host runs several paper strategies side by side: market making, grid, pairs and CVD divergence, each with its own account, limits and statistics.
- **Order-flow workspace.** Depth ladder, trade tape, footprint, volume profile and cumulative delta alongside linked charts, with a liquidity heatmap and drawings on the candle chart.
- **Playback and attribution.** Inspect simulated fills, post-fill markouts, and P&L components such as spread, fees and adverse selection.
- **Live and replay share one core.** A strategy runs the same code on live data and on recorded days. A captured live run can be replayed and checked against the original decisions.
- **Research lab.** A registry of trading hypotheses with frozen parameters, replayed over recorded data with fees, latency and queue rules, and scored out of sample. The result is a strict verdict, and "no evidence" is the usual honest one.
- **Risk and recovery.** Position, order-rate and loss limits guard every instance. Kills, positions and statistics survive restarts, and services wait for the database instead of running without storage.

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
  F["Perpetual and spot venues<br/>public WS"] --> R
  F --> S["strategy_host<br/>paper instances, risk, kill switch"]
  V --> S
  S --> T
  T --> L["research lab<br/>python, replay + validation"]
  F --> X["terminal<br/>manual paper orders"] --> D
  X --> T
```
One bot process per pair (`bot` for ETH/USDT, `bot-btc` for BTC/USDT) serves its own API; both share one TimescaleDB and every row carries its `symbol`. `strategy-host` is a separate service with its own paper engine. Full detail: [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Strategy platform

`strategy-host` starts one instance per file in `config/strategies/`. Limits over all instances are in `config/strategies.yaml`.

| Strategy | Instances | What it does |
|---|---|---|
| `mm` | `mm-eth`, `mm-btc`, `mm-eth-fast`, `mm-btc-fast` | The quoting engine of the bots, ported to the platform, on three spot venues; the `-fast` instances requote on the touch |
| `mm_pro` | none configured | `mm` with a ladder, queue keeping, imbalance skew, toxic pull and a perp hedge, each switchable; registered, no instance configured |
| `grid` | `grid-sol` | Buys below and sells above the mid on a perpetual, with an inventory cap and a trend stop |
| `pairs` | `pairs-eth-btc` | Two-leg mean reversion of ETH against BTC perpetuals |
| `cvd_div` | `cvd-btc` | Fades a second price extreme when cumulative volume delta diverges |
| `probe` | `probe-a`, `probe-b` | Test instances: small orders that exercise the runtime and lose the spread by design |
| `fbo`, `brk`, `absorb` | none configured | Order-flow setups (false breakout, breakout of a level, absorption), Rust twins of lab hypotheses H04, H02 and H03 |

Every instance has position, order-size, order-rate, daily-loss and drawdown limits. The host adds a gross limit and a daily loss limit over all of them. A kill comes from a breach or from the kill file `config/KILL`, and it survives restarts.

**Status.** The platform runs in paper (`strategy-host` on port 8087, pages `/strategies` and `/strategies/<id>` in the dashboard). These are research implementations, and none of them is shown to be profitable. On recorded days (65.7 h, one week, one parameter set each) `grid` ended +41.89 USD, `cvd_div` -22.73 USD and `pairs` -4.30 USD at retail fees, all within noise of zero ([report](research/f3_plugins/REPORT.md)). The new `mm` takes the same decisions as the old engine on the golden windows (99.998 % of 3.2 M commands equal) but the closed-loop comparison did not meet its tolerance on the number of orders; the result and the cause are in the [parity report](research/f3_parity/REPORT.md). The 24 h exit run of the host (F3-V04) did not reach 24 h in one piece: the longest piece was 19.4 h, and on 2027-01-01 the owner accepted 56.6 h in sum over nine starts, with reservations ([architecture](docs/ARCHITECTURE.md), section 13.3). Three of the market maker instances were stopped by their 20 % drawdown guard during the run: after fees the market maker loses money. If the host loses its database it keeps running: cancels and kills work as before, and no new order is accepted until the database is back. Operating it, including every kill path and adding a plugin in five steps: [`docs/RUNBOOK.md`](docs/RUNBOOK.md) section 15; how it is built: [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) section 13.

| | |
|---|---|
| ![Strategies: host limits and nine paper instances with state, position, equity, day P&L and data health.](docs/img/strategies.png) | ![Strategy detail: grid-sol with price and fills, grid levels, P&L split, equity and drawdown.](docs/img/strategy-detail.png) |
| **Strategies.** Host limits and every paper instance. The shot shows one killed and one locked instance, and most of them losing at retail fees. | **Strategy detail.** Price with fills, resting grid levels, P&L split into spread, inventory, fees and funding, equity and drawdown. |

## Research lab

`research/lab/` registers a trading idea as a hypothesis (statement, data, rules, parameter grid), replays it over the recorded days with fees, latency and queue rules, and scores it out of sample: net bps with a confidence interval, deflated Sharpe, overfitting probability. Nothing reaches a strategy before it has a verdict.

```bash
python -m venv .venv-lab && .venv-lab/bin/pip install -r research/lab/requirements.txt   # Windows: .venv-lab\Scripts
cd research
python -m lab list      # hypotheses and their runs
python -m lab new ...   # register a hypothesis (frozen by its first run)
python -m lab run ...   # replay it over recorded data
python -m pytest lab/tests
```

The lab reads the recorder's TimescaleDB read-only (connection from `LAB_DATA_DSN` or the `POSTGRES_*` variables of `.env`); the data comes from the recorder's TimescaleDB, see [`research/lab/DATA.md`](research/lab/DATA.md) for what it holds and how long. Fifteen rows are registered: hypotheses H01-H14 and the pair scan S01. None has an `evidence` verdict: H03, H06, H09 and H10 are `negative`, the rest `no evidence` (a scan only nominates candidates). H09 and H10 are retired by their own kill rules. The dashboard shows the board at `/lab` and a hypothesis at `/lab/<id>`; the read API is `GET /api/lab/*`.

![Lab: seven registered hypotheses, none evaluated yet, with the three steps of new, run and eval.](docs/img/lab.png)

**Lab.** The board before the first evaluation (an older shot than the results above): seven registered hypotheses, no results, and the rule of what a verdict needs.

## Screenshots

Captured at 1920×1080 from the local Docker stack (December 8, 2026; the strategy and lab pages on December 16, 2026). Market feeds are public. Orders and balances are simulated.

| | |
|---|---|
| ![Live ETH/USDT: loaded Print Chart, P&L, inventory risk and aggregated order book](docs/img/live-eth.png) | ![Microstructure: Order flow, venue divergence and post-fill markouts.](docs/img/microstructure.png) |
| **Live ETH/USDT.** Print Chart after warm-up, with paper P&L, inventory risk and market depth. | **Microstructure.** Order flow, venue divergence and post-fill markouts. |
| ![P&L attribution: Spread, inventory, adverse selection and fees.](docs/img/pnl.png) | ![Session replay: Review a recorded session with signals and simulated fills.](docs/img/replay.png) |
| **P&L attribution.** Spread, inventory, adverse selection and fees. | **Session replay.** Review a recorded session with signals and simulated fills. |
| ![Session analytics: Paper performance, fills and risk over time.](docs/img/analytics.png) | ![Perpetual screener: Ranked instruments, volume and market activity.](docs/img/screener.png) |
| **Session analytics.** Paper performance, fills and risk over time. | **Perpetual screener.** Ranked instruments, volume and market activity. |
| ![Cross-venue monitor: Basis, funding and paper activity across venues.](docs/img/arbitrage.png) | ![Market-data recorder: Recorder status, stream coverage and instrument catalog.](docs/img/data.png) |
| **Cross-venue monitor.** Basis, funding and paper activity across venues. | **Market-data recorder.** Recorder status, stream coverage and instrument catalog. |
| ![Prediction markets: Market quotes and paper fills.](docs/img/polymarket.png) | ![Trade journal: Closed paper trades, fees, P&L and excursion metrics.](docs/img/journal.png) |
| **Prediction markets.** Market quotes and paper fills. | **Trade journal.** Closed paper trades, fees, P&L and excursion metrics. |
| ![Order-event audit: Recorded events across the paper order lifecycle.](docs/img/audit.png) | ![Strategy research: Recorded-data experiments and execution diagnostics.](docs/img/research.png) |
| **Order-event audit.** Recorded events across the paper order lifecycle. | **Strategy research.** Recorded-data experiments and execution diagnostics. |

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

Try without Docker, database or network (Windows/Linux, Rust toolchain only): `cargo run --release -p bot_core --bin demo_replay -- --data crates/bot_core/tests/fixtures/f3/btcusdt_4min.jsonl` replays 4 minutes of recorded BTCUSDT data three times and shows that the same input gives the same decisions, fills and digest.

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

Then open http://localhost:3300 and log in with the password you hashed (the bot answers the login, or the
paper terminal while the bot is stopped). Day-to-day operation (start/stop,
kill, clear-kill, restart behaviour, password rotation): [`docs/RUNBOOK.md`](docs/RUNBOOK.md).

| Service | URL |
|---|---|
| Dashboard | http://localhost:3300 (`MM_DASHBOARD_PORT`) |
| ETH bot API / WS | http://localhost:8080 · ws://localhost:8080/ws |
| BTC bot API / WS | http://localhost:8081 · ws://localhost:8081/ws |
| Polymarket simulator API | http://localhost:8082 |
| Arbitrage monitor API | http://localhost:8083 |
| Screener API | http://localhost:8084 |
| Market-data recorder API | http://localhost:8085 |
| Paper terminal API / WS | http://localhost:8086 |
| Strategy host API | http://localhost:8087 |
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

On January 1, 2027, `cargo test --workspace` passed 1722 tests locally (in a Linux container) with 0 failures; 101 more are ignored by default. The Python lab has its own suite (`research/lab/tests`); some of its tests need Docker or a database and are skipped without one. See the [CI workflow](.github/workflows/ci.yml) for automated checks.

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
| `MM_NO_DATABASE` | Local runs and tests only: `1` starts a service without a database. Nothing is stored and the bot stays halted |

Copy the [environment example](.env.example) and keep the resulting `.env` local.

## Configuration

`config/config.yaml` (mounted read-only into the bots; change it and restart the bot). Risk limits are fractions of
`risk.capital_usd` (default 10000 per pair): `quoting.quote_notional_pct` 0.05, `risk.max_position_pct` 0.50,
`risk.daily_loss_pct` 0.03, `risk.max_drawdown_pct` 0.20, plus `risk.price_collar_bps` 50 and
`risk.all_venues_down_kill_secs` 30. Base-unit sizes are derived from the live mid each cycle, so the same file serves any pair.
The old `*_eth` / `daily_loss_limit_usd` keys are rejected at startup with a clear error.
`dashboard.allowed_origins` / `allowed_hosts` must list the URL you open the dashboard from.

Other services have their own files: `platform.yaml` (recorder), `terminal.yaml`, `strategies.yaml` with one file per instance in `strategies/`, `screener.yaml`, `arbitrage.yaml`, `polymarket.yaml`. Venue fees are in `config/fees/`. A change needs a restart of that service.

## How a paper fill happens

There are two fill models.

**Bots (`bot`, `bot-btc`).** Each quoting cycle (default 500 ms, scaled by regime) the engine places a bid and an
ask around the cross-venue mid (`quoting.base_spread_bps`, skewed by inventory).
The paper venue fills a resting order when a real trade on that venue prints
through our price (sell aggressor at or below our bid, buy aggressor at or above
our ask), at our quoted price, with the configured maker fee. It assumes we are
always at the front of the queue — an optimistic simplification, documented in
`config/config.yaml`.

**Terminal and `strategy-host`.** A resting order joins the back of the displayed queue. Prints at its price
eat the queue ahead first, and one print never fills more than its own size. Orders and cancels arrive after a
configured latency. Marketable orders walk the recorded book and pay the taker fee.

**Terminal alerts.** The terminal can watch for a price, a level or a big density while the page is closed. Alerts show only on the page; they never send an order or an outside message.

**Density screener.** One table of large resting orders over the Binance USD-M symbols with the largest volume, with how long each stands and whether it was eaten or pulled. It is **off by default** (`scan` of `config/terminal.yaml`, at most 100 symbols). It sees the nearest 20 levels of a book (0.007 % of the price on BTC, 0.013 % on ETH) and the full book only of a symbol that is open; "stands" counts from when the screener first saw the order.

## Paper trading limits

The bots' fill model assumes front-of-queue execution. The model of the terminal and the strategy platform has a queue and latency, but it cannot see hidden size. Neither includes market impact. Live exchange execution has not been validated. The paper stack uses public market data and requires no exchange credentials.

## Features by workflow

| Workflow | Capabilities |
|---|---|
| **Configure the workspace** | Drag and resize widgets, save layouts, link chart symbols, and remap paper-order hotkeys. |
| **Read order flow** | DOM ladder, depth density and iceberg indications, trade tape with aggregation and size filters, footprint, volume profile, cumulative volume delta, open interest, historical cluster search, and a liquidity heatmap and drawings on the candle chart. |
| **Plan and manage paper orders** | Position sizing from entry, stop and target, order presets, positions, order log and fills, daily loss and profit locks. Limit, fill-or-kill, stop and stop-limit orders, and a protecting stop on every position that can be moved but not cancelled. |
| **Inspect market making** | ETH/USDT and BTC/USDT engines, simulated fills, session replay, P&L attribution, inventory and post-fill markouts. |
| **Run strategies in paper** | Several instances in one host, limits per instance and over all, kill switch, restore after a restart, P&L split, markouts, replay over recorded data. |
| **Review trades** | Round trips, fees, maximum favorable and adverse excursions, tags and notes, grouped results by setup and time, CSV export. |
| **Compare markets and run research** | Perpetual screener, basis and funding monitor, Polymarket paper simulation, signal diagnostics, fill-model comparisons and maker fee-tier matrix. |
| **Monitor operations** | Recorder coverage, instrument catalog, service health, audit events and persistent paper risk controls. |

## Docs

- `docs/ARCHITECTURE.md` — components, channels, ADRs, schema
- `docs/platform/BLUEPRINT.md` — design of the strategy platform
- `docs/RUNBOOK.md` — operator guide: start/stop, kill paths, clear-kill, restart, rotation, strategy host (section 15), manual paper terminal (section 17)
- `docs/platform/STRATEGIES.md` — strategy catalog with the evidence measured so far
- `research/lab/DATA.md` — what the lab can read: tables, rows, holes, retention
- `CHANGELOG.md` — what changed

## Project structure
```
crates/shared_core    types, venue clients, paper venue
crates/bot_core       engines and services; binaries: mm_bot, strategy_host, terminal,
                      platform, screener, arb_bot, pm_bot, backtest, replay
crates/dashboard_api  Axum REST + WS
dashboard/            Next.js terminal
migrations/           TimescaleDB schema
config/               service settings, strategy instances, venue fees
research/             experiments and reports on recorded data
research/lab/         hypothesis registry, replay engines, validation kit (Python)
docs/                 architecture, runbook, platform notes, screenshots
research/regime/    regime model training (optional)
deploy/             extra compose projects (A/B variants, arbitrage monitor)
```

## Deployment

Run locally with Docker Compose. TimescaleDB and Redis persist data in Docker volumes. See the [runbook](docs/RUNBOOK.md) for startup, backups and recovery.

## Security
Paper only, no exchange keys, all host ports bound to `127.0.0.1`, no secrets in the repo (`.env` is git-ignored, `.env.example` lists names). The bot refuses to boot with a weak secret or PIN. Policy and reporting: [SECURITY.md](.github/SECURITY.md).

## Contributing
Notes for changes and pull requests: [CONTRIBUTING.md](.github/CONTRIBUTING.md). Conduct: [CODE_OF_CONDUCT.md](.github/CODE_OF_CONDUCT.md).

## License
MIT, see [LICENSE](LICENSE).
