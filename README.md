# MM Bot — crypto market-making system (paper trading)

A Rust market-making engine that quotes ETH/USDT and BTC/USDT against live public
market data from Binance, Coinbase and Kraken, fills **simulated (paper) orders**
against the real trade tape, and streams everything to a Next.js trading terminal.

![Live trading terminal](docs/screenshots/live-1600.png)

> **Paper only. Paper-ready, not live-ready.** `execution.mode: "paper"` is the default and the
> only mode this repo runs. No exchange keys are needed or used. Live trading is gated behind a
> separate build feature and a checklist (`LIVE_TRADING.md`); do not enable it. See
> [Paper simplifications](#paper-simplifications) before reading any P&L number.

## What's inside

| Part | Path | What it does |
|---|---|---|
| `shared_core` | `crates/shared_core` | Types, venue clients (WS market data), paper venue with the fill model |
| `bot_core` | `crates/bot_core` | Signals (OFI, cumulative delta, momentum, vol), regime classifier, quoting engine, risk manager + kill switch, TimescaleDB persistence, restart restore. Binary `mm_bot` |
| `dashboard_api` | `crates/dashboard_api` | Axum REST + msgpack WebSocket served from the bot process (JWT auth, PIN-gated controls) |
| `dashboard` | `dashboard/` | Next.js 14 terminal: Live (print chart, heatmap, tape, P&L, inventory, quotes, regime…), Analytics, Microstructure, P&L, Replay, Health, Audit, Config |
| migrations | `migrations/` | TimescaleDB schema (applied by the bot on start) |
| config | `config/config.yaml` | Strategy, risk limits, paper fees/latency, venues |

One bot instance per pair (`bot` → ETH/USDT on :8080, `bot-btc` → BTC/USDT on :8081);
both share one TimescaleDB, every row carries its `symbol`.

## Quick start (Docker, Windows 11 / macOS / Linux)

Requires Docker with Compose v2. Building the images compiles the Rust workspace and the dashboard (several minutes the first time). Running `hash_password` below also needs a Rust toolchain (`rust-toolchain.toml`).

```bash
cp .env.example .env          # then fill AUTH_PASSWORD_HASH, JWT_SECRET, CONTROL_PIN,
                              # POSTGRES_PASSWORD, REDIS_PASSWORD, GRAFANA_PASSWORD (openssl rand -hex 24)
docker compose up -d --build
docker compose ps                       # all services Up, timescaledb healthy
curl -s localhost:8080/api/health       # ETH bot: "status":"ok","halted":false
curl -s localhost:8081/api/health       # BTC bot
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
default infra passwords: `POSTGRES_PASSWORD`, `REDIS_PASSWORD` and `GRAFANA_PASSWORD` must be set
in `.env` or `docker compose` refuses to start. Postgres and Grafana apply their password only on
first init of an empty volume, so on an existing stack change it in place and keep `.env` in step:

```bash
docker compose exec -T -e NEWPW="<new>" timescaledb sh -c \
  'echo "ALTER USER :\"u\" PASSWORD :'"'"'pw'"'"';" | psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -v u="$POSTGRES_USER" -v pw="$NEWPW"'
docker compose exec -T -e NEWGF="<new>" grafana sh -c 'grafana cli admin reset-admin-password "$NEWGF"'
```

The bot refuses to boot with a weak `JWT_SECRET` (under 32 bytes or a known dev value) or
`CONTROL_PIN` (under 6 characters, one repeated character, trivial sequence). `MM_DEV_INSECURE=1` in `.env`
overrides that check for **local paper development only** (loud WARN, rejected with `execution.mode: live`);
remove it, and use a real password, PIN and secret, before anyone else can reach the stack.

Dashboard password: generate the argon2 hash for `.env` (wrap the result in single quotes in `.env`) with

```bash
cargo run -p bot_core --bin hash_password -- <your-password>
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

## Develop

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

Names only, all in `.env.example` (values live in your git-ignored `.env`):
`DATABASE_URL`, `REDIS_URL`, `AUTH_PASSWORD_HASH`, `JWT_SECRET`, `CONTROL_PIN`, `MM_DEV_INSECURE`,
`BINANCE_API_KEY`, `BINANCE_API_SECRET`, `COINBASE_API_KEY`, `COINBASE_API_SECRET`, `COINBASE_API_PASSPHRASE`,
`KRAKEN_API_KEY`, `KRAKEN_API_SECRET` (live only, leave unset), `CONFIG_PATH`, `RUST_LOG`, `POSTGRES_USER`,
`POSTGRES_PASSWORD`, `GRAFANA_PASSWORD`, `REDIS_PASSWORD`, `POSTGRES_DB`.

Optional overrides read by Compose or the bot that are not listed in `.env.example` (see `docs/RUNBOOK.md`):
host ports via `MM_TSDB_PORT`, `MM_REDIS_PORT`, `MM_DASHBOARD_PORT`; `MM_SYMBOL` (set by compose for `bot-btc`);
`MM_MAX_CLOCK_DRIFT_MS` (default 30000; compose does not pass it through).

## Configuration

`config/config.yaml` (mounted read-only into the bots; change it and restart the bot). Risk limits are fractions of
`risk.capital_usd` (default 10000 per pair): `quoting.quote_notional_pct` 0.05, `risk.max_position_pct` 0.50,
`risk.daily_loss_pct` 0.03, `risk.max_drawdown_pct` 0.20, plus `risk.price_collar_bps` 50 and
`risk.all_venues_down_kill_secs` 30. Base-unit sizes are derived from the live mid each cycle, so the same file serves any pair.
The old `*_eth` / `daily_loss_limit_usd` keys are rejected at startup with a clear error.
`dashboard.allowed_origins` / `allowed_hosts` must list the URL you open the dashboard from.

## Paper simplifications

Read this before reading any number the dashboard shows.

- **No queue position.** The paper venue fills a resting order as soon as one real trade prints through its price,
  as if it were first in the queue, with no market impact. Fills, fill rate, spread capture and P&L are
  **optimistic** by an unmeasured amount. They are not evidence of a profitable strategy.
- **No testnet run and no live venue call** was ever made. Live order code exists behind the `live` feature but has
  never run against a venue (unknown outcomes, rate limits, signing, cancel-on-disconnect untested).
- **Live gates are not passed.** No 14-day paper stage, no backtest-live parity report (G11), no live rollout stages.
  The project is **paper-ready, not live-ready**; live needs the owner's explicit yes per stage.
- No outbound alerts (Telegram/email) and no outside heartbeat: a halt shows on the dashboard and in logs only.
- Local dev credentials may still be active on the owner's machine (see RUNBOOK "Paper limits").

## How a paper fill happens

Each quoting cycle (default 500 ms, scaled by regime) the engine places a bid and an
ask around the cross-venue mid (`quoting.base_spread_bps`, skewed by inventory).
The paper venue fills a resting order when a real trade on that venue prints
through our price (sell aggressor at or below our bid, buy aggressor at or above
our ask), at our quoted price, with the configured maker fee. It assumes we are
always at the front of the queue — an optimistic simplification, documented in
`config/config.yaml`.

## Docs

- `docs/SPEC.md` — requirements and acceptance criteria
- `docs/ARCHITECTURE.md` — components, channels, ADRs, schema
- `docs/RUNBOOK.md` — operator guide: start/stop, kill paths, clear-kill, restart, rotation
- `docs/QA.md`, `docs/REVIEW.md` — QA report (paper-ready verdict) and adversarial review
- `CHANGELOG.md` — what changed
- `docs/plan.md` — build plan and hardening sprint
- `docs/STATE.md` — progress log
- `MM_BOT_V2.md` — original technical brief
