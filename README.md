# MM Bot — crypto market-making system (paper trading)

A Rust market-making engine that quotes ETH/USDT and BTC/USDT against live public
market data from Binance, Coinbase and Kraken, fills **simulated (paper) orders**
against the real trade tape, and streams everything to a Next.js trading terminal.

![Live trading terminal](docs/screenshots/live-1600.png)

> **Paper only.** `execution.mode: "paper"` is the default and the only mode this
> repo runs. No exchange keys are needed or used. Live trading is gated behind a
> separate build feature and a checklist (`LIVE_TRADING.md`); do not enable it.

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

## Run it (Docker, Windows 11 / macOS / Linux)

```bash
cp .env.example .env          # then fill AUTH_PASSWORD_HASH, JWT_SECRET, CONTROL_PIN,
                              # POSTGRES_PASSWORD, REDIS_PASSWORD, GRAFANA_PASSWORD (openssl rand -hex 24)
docker compose up -d --build
```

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

Dashboard password: generate the argon2 hash for `.env` with

```bash
cargo run -p bot_core --bin hash_password -- <your-password>
```

PAUSE / UNPAUSE / KILL in the top bar ask for `CONTROL_PIN`. KILL cancels all
paper orders and halts quoting; the process, data feeds, API and persistence stay
up so the dashboard keeps showing the halted book. Restart the bot container to
trade again.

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
npm install
npx tsc --noEmit && npx next lint && npm run build
```

Dashboard dev server against the running bots: put `NEXT_PUBLIC_DATA_MODE=live` in
`dashboard/.env.development.local` and run `npx next dev -p 3310` inside `dashboard/`
(without it the dashboard runs on an in-browser mock feed).

The WS message contract lives in two places that must stay in sync:
`crates/dashboard_api/src/serializers.rs` ↔ `dashboard/types/index.ts`.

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
- `docs/plan.md` — build plan and hardening sprint
- `docs/STATE.md` — progress log
- `MM_BOT_V2.md` — original technical brief
