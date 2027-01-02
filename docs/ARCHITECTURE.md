# MM Bot — System Architecture (MVP / Paper Trading)

> Sections 1-9 describe the original bot. Later services have their own sections: 10 `pm_bot`, 11 `screener`,
> 12 `arb_bot`, 13 recorder, terminal and strategy host.

> Derived from the original technical brief (master spec, **§N**) and the MVP scope.
> Master ТЗ is authoritative for structure (§2/§4), modules (§5), types (§6), venue trait
> (§7), risk (§8), panels (§9), WS protocol (§10), frontend (§11), design (§12), Rust
> standards (§13), testing (§14), NFRs (§17). This document resolves the gaps the ТЗ
> leaves open and records the decisions an implementer needs before writing code.

---

## 1. Workspace Layout

Follows §4 exactly, with the MVP-specific additions called out. Single Cargo workspace
at repo root; Next.js dashboard and Python live as sibling top-level dirs (per
`folders.md` — services in subfolders).

```
MarketMaking/
├── Cargo.toml                     # [workspace] — members = shared_core, bot_core, dashboard_api
├── Cargo.lock
├── rust-toolchain.toml            # pin 1.96 stable-msvc
├── .sqlx/                         # sqlx offline query cache (committed, see ADR-007)
├── crates/
│   ├── shared_core/               # types, math, venue trait + PaperVenueClient (ADR-001)
│   │   └── src/{types,math,venues}/   # venues/{paper.rs,binance.rs,coinbase.rs,kraken.rs}
│   ├── bot_core/                  # the trading engine — one binary (main.rs) (ADR-002)
│   │   └── src/{market_data,signals,regime,quoting,risk,routing,persistence}/
│   │       └── bus.rs             # NEW: central channel registry (ADR-003)
│   └── dashboard_api/             # Axum REST+WS — a LIBRARY crate, spawned by bot_core (ADR-002)
│       └── src/{ws_handler,rest_handlers,auth,serializers,broadcast}.rs
├── research/regime/               # PyO3 side, only compiled under `ml` feature (off by default)
│   ├── regime_classifier.py
│   └── requirements.txt
├── dashboard/                     # Next.js 14 App Router (§11)
│   ├── app/ components/ stores/ hooks/ types/
│   └── lib/mock/server.ts        # NEW: mock WS data generator (ADR-009)
├── migrations/                    # sqlx migrations (§6.3 + MVP additions §6 below)
├── config/config.yaml             # runtime config (paper latencies/fees, risk limits)
├── docker-compose.yml             # tsdb + redis + prometheus + grafana (dev: DB/Redis only)
├── prometheus.yml
└── .env.example
```

**Crate dependency direction:** `shared_core` ← `bot_core` ← (`dashboard_api` as lib).
`shared_core` has zero deps on the others. `dashboard_api` depends on `shared_core` types
and on a thin `bus` handle exported by `bot_core` (or a shared `bus` crate — see ADR-002).

---

## 2. Architecture Decision Records

### ADR-001 — `PaperVenueClient` lives in `shared_core/venues/`
**Decision:** `PaperVenueClient` is implemented at `crates/shared_core/src/venues/paper.rs`,
alongside the (phase-2) `binance.rs`/`coinbase.rs`/`kraken.rs` live clients.
**Why:** The `VenueClient` trait (§7.1) is defined in `shared_core/venues/`. The whole point
of the SPEC (§2) is that Order Router/Risk/Quoting are *unaware* they talk to a simulator —
which only holds if paper and live clients are interchangeable drop-ins from the same module.
`bot_core` `use`s `shared_core::venues::PaperVenueClient` exactly as it would the live ones.
**Tradeoff:** `shared_core` gains a `tokio`+`tokio::sync` dependency (for the broadcast
subscriptions and `sleep`-based latency sim). Acceptable — AlphaLab shares this core and also
runs on tokio. Pure-math modules stay tokio-free; the dependency is feature-gated where it
matters (`venues` behind a default `venues` feature).

### ADR-002 — Single process; `dashboard_api` is a library spawned as a tokio task
**Decision:** One binary: `bot_core/src/main.rs`. It builds the channel bus, spawns all engine
tasks (§2.2), then spawns the Axum server by calling `dashboard_api::serve(bus_handle, cfg)`
as a tokio task on the **same multi-thread runtime**. `dashboard_api` is a `lib` crate, not a
second binary. No Redis pub/sub between bot and dashboard.
**Why:** The ≤250ms dashboard-lag NFR (§17) and "dashboard unaware of simulator" goal are both
trivially met when the WS fan-out reads the *same in-process tokio broadcast channels* the
engine already publishes to — zero serialization/transport hop between engine and API.
Two-binaries-over-Redis would add a serialize→Redis→deserialize round trip on every tick and a
second moving part for no MVP benefit. Two runtimes in one process adds complexity with no
latency win over one shared multi-thread runtime (Axum gets its own worker threads via tokio's
scheduler already). Simplest thing that meets the NFR wins.
**Tradeoff:** Bot and dashboard share a fate (one crashes → both down). For a single-user paper
bot that is acceptable and actually desirable (dashboard is meaningless without the engine).
The `redis` crate is still wired for the §6.3 persistence/pub-sub-to-future-consumers path, not
for bot↔dashboard.
**Phase-2 escape hatch:** `dashboard_api::serve()` takes a `BusHandle` trait object. Swapping the
in-process handle for a Redis-subscribing handle later is a localized change.

### ADR-003 — Channel bus: typed `tokio::broadcast` per stream, one `mpsc` order pipe
**Decision:** A `Bus` struct (in `bot_core/src/bus.rs`) owns one `broadcast::Sender<T>` per
domain stream and hands out `Sender`s to producers + `subscribe()` to consumers. Order flow
(Quoting→Risk→Router) uses bounded `mpsc`, not broadcast (single consumer, backpressure wanted).
**Why:** Broadcast = fan-out to many readers (engine tasks AND the dashboard WS layer subscribe
to the same `Orderbook`/`Trade`/`Fill`/`Quote`/`Signal`/`Regime`/`Pnl`/`Position`/`Health`
senders). §13.1 R-03 forbids `Mutex` in the hot path — message passing is the mandated pattern.
See §3 below for the full channel map + capacities.
**Tradeoff:** `broadcast` drops oldest for slow receivers (lagged). That is correct for a live
dashboard (skip stale ticks) but **wrong for persistence** — so the PersistenceWriter consumes
via a dedicated unbounded-ish path (large-capacity broadcast + lag alarm, or a tee'd mpsc) so no
fill is ever dropped (§17 "fill reconciliation 100% accuracy"). Fills specifically also flow on
an `mpsc` to the writer, not only broadcast.

### ADR-004 — WS fan-out: per-client task draining shared `broadcast::Receiver`s, msgpack at the edge
**Decision:** On WS upgrade, `dashboard_api` spawns one task per connected client. That task
holds its own `broadcast::Receiver` clone for each subscribed stream, `select!`s across them,
applies the per-stream cadence (§10.1: tick 250ms, orderbook 100ms, signal/pnl 1s, health 5s,
fill/quote/regime/position on-change), encodes with `rmp-serde` **inside the per-client task**
(serialize once per client, immediately before `send`), and writes to the socket.
**Why:** Serializing at the edge (not centrally) keeps the engine free of any msgpack work and
lets each client be at a different cadence/backpressure state without coupling. With a single
MVP user the cost is negligible; the design still scales to a handful of clients. A central
"serialize once, send to all" optimization is deferred (premature for N≈1).
**Cadence implementation:** each rate-limited stream wraps its receiver in a
`tokio::time::interval` gate (coalesce: keep latest, emit on tick) so a 4kHz orderbook feed
becomes a 10Hz (100ms) WS stream — meets ≤250ms lag with margin and bounds client bandwidth.
**Auth:** JWT validated **at handshake** (Bearer in `Sec-WebSocket-Protocol` or query param,
since browsers can't set WS headers — decided: query param `?token=`, validated before upgrade;
see ADR-008). Invalid/expired → 401, no upgrade.

### ADR-005 — Persistence write path: buffered 100ms batch writer, replay-friendly
**Decision:** `PersistenceWriter` is one task draining the fills/quotes/signals streams into
in-memory `Vec` buffers, flushed every 100ms (or on buffer size threshold, whichever first) via
**sqlx multi-row `INSERT`** inside one transaction per table per flush. On kill/shutdown the
buffer is force-flushed (§8.3 step 4, §16.3 step 4).
**Why:** Per-row inserts at tick rate would saturate the DB and add latency jitter to the hot
path; 100ms batching matches §2.2 ("PersistenceWriter buffered 100ms") and keeps the writer off
the quoting cycle entirely (it's a separate task reading channels). Every row carries the
authoritative `ts TIMESTAMPTZ` from the event, so Session Replay (phase-2 Page 5) reconstructs
state purely by replaying rows ordered by `ts` — no extra event-sourcing log needed.
**Tradeoff:** Up to 100ms of un-persisted data lost on a hard crash (not graceful shutdown).
Acceptable for paper trading; fills also pass through Redis (§6.3) as a secondary durability hop
if needed later.

### ADR-006 — Regime classifier: one `RegimeClassifier` enum behind `trait Classifier`
**Decision:** `regime/mod.rs` exposes `trait Classifier { fn classify(&self, f: &SignalFeatures)
-> RegimeState; }`. Two impls: `RuleClassifier` (`regime/rules.rs`, §5.3 thresholds, the MVP
default) and `GmmClassifier` (`regime/classifier.rs`, PyO3, compiled only under `--features ml`).
A constructor `RegimeClassifier::new(cfg)` returns `Box<dyn Classifier>`: picks Gmm when `ml` is
on AND a model file exists, else falls back to `RuleClassifier` (logs a warning — never panics,
per SPEC §4). `features.rs` computes the §5.3 vector for both paths regardless of feature flag.
**Why:** Same interface for present (rules) and future (GMM) satisfies SPEC §4 and §5.3 with no
call-site changes when the model lands. PyO3, `pyo3`, and the `research/regime/` build are all behind the
`ml` cfg so the default MVP build needs no Python toolchain.
**Tradeoff:** `Box<dyn>` dynamic dispatch on the 1s regime task — irrelevant cost at 1Hz.

### ADR-007 — sqlx offline mode for CI without a DB
**Decision:** Build/CI uses `SQLX_OFFLINE=true` against the committed `.sqlx/` query-metadata
cache. Developers regenerate it with `cargo sqlx prepare` (sqlx-cli) after changing any query,
and CI runs `cargo sqlx prepare --check` to fail if the cache is stale.
**Why:** `sqlx`'s compile-time query checking otherwise needs a live `DATABASE_URL` at build
time; CI on GitHub Actions shouldn't depend on a running TimescaleDB just to `cargo build`/clippy.
The integration-test job *does* spin up TimescaleDB (service container) and runs migrations.
**Tradeoff:** Contributors must remember `cargo sqlx prepare`; the `--check` gate enforces it.

### ADR-008 — Auth shape (single-user, read-only + 2 PIN-gated mutations)
**Decision:** `POST /api/login` (password checked against the argon2 hash in `AUTH_PASSWORD_HASH`) → JWT (HS256,
`JWT_SECRET`, `dashboard.jwt_expiry_secs` = 1h, no refresh — re-login on expiry, SPEC §3). `/api/login` and the
liveness probe `/api/health` are open; history, config and control routes require a valid `Authorization: Bearer` JWT.
WS upgrade takes the token as `?token=` query param (browser WS can't set headers). The mutating endpoints are
`POST /api/control/{pause,unpause,kill,clear-kill}` (`resume` aliases `unpause`) — each additionally requires a correct
`CONTROL_PIN` in the body (server-side check). All other endpoints are read-only (S-05). Since H-S1 every route sits behind a
`Host` allowlist and an `Origin` allowlist (§8), and boot refuses a weak `JWT_SECRET` / `CONTROL_PIN` unless `MM_DEV_INSECURE=1` (paper only).
**Why:** Matches SPEC §3 exactly; argon2 (not bcrypt) per current Rust crypto guidance.

### ADR-009 — Frontend buildable against a mock WS generator before backend exists
**Decision:** `dashboard/lib/mock/server.ts` is a client-side generator that emits the exact
`WsMessage` union (§10.1) shapes on the same cadences, fed into the same `useWebSocket` decode
path via a `NEXT_PUBLIC_WS_MODE=mock|live` env switch. In `mock` mode `useWebSocket` swaps the
real `WebSocket` for an in-browser emitter producing plausible random-walk market data + periodic
fills/regime/health. msgpack encode/decode is exercised in mock mode too (encode in the mock,
decode in the hook) so the binary path is real.
**Why:** Lets the user see all 15 Live panels + Health page animating **before any Rust ships**
(SPEC requirement). The contract is the §10.1 TS types — frozen first (T-30) so mock and real
backend target the identical schema.

---

## 3. Channel / Data-Flow Map

All channels created in `bot_core::Bus::new()`. Payloads are `shared_core` types (or thin
wrappers). `broadcast` unless noted. Capacities chosen for ~hours of ETH/USDC tick rate with
headroom; lagged-receiver warnings are logged.

| Channel | Kind | Payload | Cap | Producers → Consumers |
|---|---|---|---|---|
| `orderbook_tx` | broadcast | `Orderbook` (per venue) | 1024 | MarketData → Signals, Quoting(mid), PaperVenueClient(fill model), WS, Persistence |
| `trade_tx` | broadcast | `Trade` | 4096 | MarketData → Signals, **PaperVenueClient (drives fills)**, WS(tape), Persistence |
| `signal_tx` | broadcast | `SignalState` | 256 | Signals → Regime(features), Quoting, WS, Persistence |
| `regime_tx` | broadcast | `RegimeState` | 64 | Regime → Quoting, WS, Persistence |
| `quote_tx` | broadcast | `Quote` (per venue) | 256 | Quoting → WS, Persistence |
| `order_cmd` | **mpsc** | `OrderCmd` (place/cancel) | 512 | Quoting → Risk(gate) → Router (single consumer chain, backpressure) |
| `fill_tx` | broadcast | `Fill` | 1024 | PaperVenueClient → Risk/Position, Pnl, WS, Persistence |
| `fill_persist` | **mpsc** | `Fill` | unbounded* | PaperVenueClient → PersistenceWriter (never-drop path, ADR-003) |
| `position_tx` | broadcast | `PositionState` | 64 | Risk → Quoting(skew), Pnl, WS |
| `pnl_tx` | broadcast | `PnLState` | 64 | Pnl → WS, Persistence(daily rollup) |
| `alert_tx` | broadcast | `Alert` | 256 | any task → WS(panel 1.15), Persistence(`alerts`), tracing log |
| `health_tx` | broadcast | `HealthSnapshot` | 16 | HealthMonitor → WS(page 6) |
| `kill_switch` | `Arc<AtomicBool>` | — | — | Risk/signals set; all tasks read (lock-free, §8.3) |
| `mode_state` | `Arc<RwLock<RunMode>>` | Running/Paused/Killed | — | control endpoints write; Quoting reads |

\* `fill_persist`: use a high-capacity bounded mpsc (e.g. 65536) with a hard error+alert if it
ever fills, rather than truly unbounded, to bound memory while preserving 100%-fill guarantee.

**Hot-path rule (R-03):** the Quoting→Risk→Router chain uses `mpsc` + atomics only; no `Mutex`.
Risk pre-trade checks (§8.1) read `PositionState`/`AtomicBool`/cached limits from memory — <1μs.

---

## 4. Database (TimescaleDB)

§6.3 schema is used **as-is** (`fills`, `quotes_sent`, `signals`, `daily_pnl` hypertables).
MVP additions required by the Health page (Page 6) and the Alert Log panel (1.15) are below; the tables
added by the hardening sprint follow after them (§4.1). Migrations live in `migrations/` and are embedded in the binary.

```sql
-- alerts (hypertable) — backs Panel 1.15 + Page 6.5 error-rate chart + persistence of alert_tx
CREATE TABLE alerts (
    severity TEXT NOT NULL,          -- INFO | WARNING | ERROR | CRITICAL
    kind     TEXT NOT NULL,          -- VenueError | StaleData | Reconciliation | RiskWarning | System
    venue    TEXT,                   -- nullable
    message  TEXT NOT NULL,
    ts       TIMESTAMPTZ NOT NULL
);
SELECT create_hypertable('alerts', 'ts');
CREATE INDEX ON alerts (ts DESC, severity);

-- venue_health (hypertable) — backs Page 6.1/6.2 latency history + status grid
CREATE TABLE venue_health (
    venue       TEXT NOT NULL,
    status      TEXT NOT NULL,       -- CONNECTED | DEGRADED | DOWN
    latency_ms  NUMERIC,
    update_rate NUMERIC,             -- msgs/s, for Page 6.3 data quality
    ts          TIMESTAMPTZ NOT NULL
);
SELECT create_hypertable('venue_health', 'ts');
CREATE INDEX ON venue_health (ts DESC, venue);
```

- `quotes_sent`/`signals` already carry `regime` so the regime timeline (phase-2) is replayable.
- `daily_pnl` is a rollup written once/day (or recomputed on demand) by the Pnl task.
- Retention: add a TimescaleDB retention policy (e.g. drop raw `orderbook`-level data >7d) in a
  later migration — not MVP-critical, raw orderbook isn't even persisted in MVP (only signals/
  quotes/fills/alerts/health are), so storage stays bounded.
- All queries parameterized via sqlx (S-08); `.sqlx/` cache committed (ADR-007).

### 4.1 Tables added by the hardening sprint

| Table | Migration | Purpose | Written by / read by |
|---|---|---|---|
| `pnl_snapshots` | 008 | Per-second P&L curve per symbol, served by `GET /api/history/pnl` | persistence writer / history API |
| `kill_state` | 009 | Durable kill switch, one row per symbol (`symbol` PK, `reason`, `killed_at`); present = halted. Written before the cancel-all, read at startup before any trading task is spawned (unreadable store = start halted), deleted only by `clear-kill` | `dashboard_api::halt` (`PgKillStore`) |
| `order_events` | 010 | Append-only order lifecycle: `CREATED` (before the venue call), `ACK`, `REJECT` (+ reason), `CANCEL`; partial unique index on `client_order_id` for `CREATED`. Plain table: a Timescale unique index must include the partition column | router (via `OrderEventSink`) |
| `risk_state` | 011 | Daily-loss / drawdown baselines per symbol: `day`, `day_start_equity`, `peak_equity`, `capital_usd`; restored on restart and on clear-kill | risk publisher / restore |
| `md_trades`, `md_book` | 015 | Market-data recorder (F-13): raw public trades and top-20 book snapshots per venue; see §4.2 | `persistence::recorder` / research queries |
| `fills_archive`, `pnl_snapshots_archive` | none (manual, `docs/ops/`) | Paper history moved aside by hand with `archived_at` / `archive_reason`; never read by the bot | operator |

Symbol isolation (migration 007): every row of `fills`, `signals`, `quotes_sent`, `pnl_snapshots` carries its `symbol`; ETH and BTC instances share one database.

### 4.2 Market-data recorder (F-13)

`bot_core::persistence::recorder` records public market data for replay and microstructure research. It is an observer: two broadcast taps (`trade_tx`, `orderbook_tx`) feed a bounded queue (`recorder.queue_cap`, 8192 rows) with `try_send`; a full queue drops the row and counts it, nothing on the quoting path ever waits. One writer task flushes by size (`flush_max_rows` 1000) or time (`flush_interval_ms` 500) with one multi-row INSERT per table. A failed or timed-out (5 s) batch is dropped and counted, not retried. The counters (written, dropped, write errors per minute) are logged once a minute (`recorder last minute`); a non-zero `dropped` logs at WARN.

- `md_trades(ts, recv_ts, symbol, venue, price, size, side, trade_id)`: `ts` exchange time, `recv_ts` local arrival, `side` = aggressor. Our own paper fills (`is_our_fill`) are excluded.
- `md_book(ts, recv_ts, symbol, venue, bid_px[], bid_sz[], ask_px[], ask_sz[])`: best level first (bids descending, asks ascending), `recorder.depth` (20) levels, one snapshot per venue every `recorder.snapshot_interval_ms` (250), only if the book changed since the last snapshot (forward-fill gaps).
- 1-day chunks, compression after 1 day (segmentby `symbol, venue`), retention 30 days; index `(symbol, venue, ts DESC)`. Compressed chunks reject UPDATE/DELETE (never needed here).
- Config: `recorder.enabled` (default true), `snapshot_interval_ms` 50..=60000, `depth` 1..=100, `flush_interval_ms`, `flush_max_rows`, `queue_cap` (>= `flush_max_rows`); validated at startup.

Measured sizing (2026-11-23, ETH/USDT + BTC/USDT bots on 3 venues, 10 min, 0 rows dropped, 0 write errors):

| Table / venue | Rows per minute |
|---|---|
| `md_book`, each of 3 venues, each pair | about 240 (4 per second, as configured) |
| `md_trades` binance ETH / BTC | 1335 / 4307 |
| `md_trades` coinbase, kraken (USDT pairs are thin) | 0 to 5 |

| Table | Bytes per row | MB per hour (both pairs) |
|---|---|---|
| `md_trades` uncompressed (with index) | about 115 | about 39 |
| `md_book` uncompressed (with index) | about 1250 | about 107 |
| both, after compression (measured on a copy: 7.4x trades, 6.1x books) | 12 / 189 | about 4 / 16, total about 20 |

So about 145 MB/h while a chunk is open and about 20 MB/h (0.5 GB/day) once compressed: 30 days of both pairs is about 15 GB, plus up to one uncompressed day (about 3.5 GB). Quote cycle unchanged by the recorder: `order_events` and `quotes_sent` per 10 min before / after were ETH 13358 / 14091 and 3577 / 3596, BTC 12172 / 12079 and 3568 / 3594. Quiet markets record fewer trades; busy markets more.

---

## 5. Frontend Architecture (§11)

### 5.1 Chart libraries — confirmed per panel (§11.2)
MVP renders Page 1 (panels 1.1–1.15) + Page 6 (6.1–6.5). Library assignment is taken from
§11.2 verbatim; the MVP-relevant set:

| Panel | Library |
|---|---|
| 1.1 Print Chart, 1.2 Cum Delta | TradingView Lightweight Charts (canvas, fast) |
| 1.3 Trade Histogram | Recharts BarChart |
| 1.4 Orderbook Heatmap | D3.js custom |
| 1.9 Phase Space 2D / 3D | Recharts Scatter / React Three Fiber |
| 1.11 Signals (sparklines) | Lightweight Charts mini |
| 1.5 Tape, 1.6 P&L*, 1.7 Inventory, 1.8 Quotes, 1.10 Regime, 1.12 Book, 1.13 PerVenue, 1.14 Fills, 1.15 Alerts | plain React + Tailwind + `ui/` primitives |
| 1.6 equity curve | Lightweight Charts line |
| 6.2 Latency history, 6.4 Resource, 6.5 Error rate | Recharts line/bar |
| 6.1 Status grid, 6.3 Data quality | plain React + StatusDot |

### 5.2 Zustand store layout (§11)
One store per domain stream, matching the channel map — `marketStore`, `signalStore`,
`regimeStore`, `positionStore`, `pnlStore`, `fillStore`, `alertStore`, `healthStore`. Each store
exposes a `pushX(msg)` action called by the WS hook and selectors panels subscribe to. Stores
hold **bounded ring buffers** (e.g. last N ticks / 50 alerts / 200 tape rows) — never unbounded
growth.

### 5.3 Single `useWebSocket` hook + msgpack decode + render batching
**Decision (the batching pattern):** the WS hook decodes each binary frame (`useMsgpack`) and
routes it to the right store action — but **high-frequency streams do not call `set()` per
tick**. Instead:
- The hook accumulates incoming ticks into a **mutable `useRef` buffer** (no React render on
  arrival).
- A single `requestAnimationFrame` loop (≈60fps, ~16ms) flushes the latest buffered value into
  Zustand once per frame via a batched `set()`. Charts that draw imperatively (Lightweight
  Charts / D3 / R3F) read from the ref directly and call their own `.update()` in the same rAF —
  **bypassing React render entirely** for the canvas panels.
- Low-frequency / discrete events (fill, regime, alert, position, health) go straight to `set()`
  — they're rare enough that a render per event is fine.

**Why:** A 10Hz orderbook + 4Hz tick + tape stream would thrash React if each frame called
`set()`. Ref-buffer + single rAF flush caps re-renders at screen refresh rate and keeps the
≤250ms dashboard-lag NFR with huge margin while staying smooth. This is the explicit "refs not
re-render per tick" pattern the build brief asks for.

`useWebSocket` also owns: reconnect with backoff, JWT-in-query handshake (ADR-008), and the
`mock|live` switch (ADR-009).

---

## 6. Process Lifecycle (§16.2 / §16.3, MVP)

**Startup:** TimescaleDB ready → `sqlx migrate run` → Redis ready → bot: load+validate
`config.yaml` (+ secret strength check) → build `Bus` (skip PyO3 unless `ml`) → connect DB → restore persisted fills and risk baselines →
read the persisted kill (`kill_state`, fail closed) → venue clients → `MarketDataManager` connects 3 public WS feeds →
**startup gate** (`bot_core::supervisor::start_trading`): a persisted kill starts the bot HALTED with no trading tasks,
otherwise venues must pass the startup reconciliation (no unknown open order) before quoting/router/reconciler are spawned →
spawn the supervisor, risk publisher, clock monitor, health sampler and `dashboard_api::serve()` → enter loop. Cold start ≤5s (§17).

**Kill / resume (H-B16, H-B20, H-B22):** any trigger (manual, daily loss, drawdown, all venues down, clock drift, startup/resume
reconcile mismatch) raises the kill flag at once and records the reason; the durable row is written on a background task
(timeout, retry, CRITICAL alert if it cannot be stored). The `Supervisor` cancels every venue until flat (repeated, bounded) while the
trading tasks stop, drops order commands queued before the kill, then waits for `clear-kill`. Resume = reload fills + baselines →
reconcile → respawn tasks; any failure re-halts. Market data, P&L publishing and the API keep running while halted. Operator view: `docs/RUNBOOK.md`.

**Shutdown (SIGTERM/SIGINT, Windows: ctrl-c handler):** raise `shutdown`, then `kill_switch=true` (in that order, so the
supervisor does not persist a graceful stop as a kill) → `cancel_all()`
on all 3 `PaperVenueClient`s in parallel → force-flush persistence
buffer → emit "stopped" alert (log + dashboard, not Telegram per SPEC §1) → exit(0).

---

## 7. Non-Functional Mapping

| NFR (§17) | How the architecture meets it |
|---|---|
| Dashboard lag ≤250ms | In-process broadcast (ADR-002/004) + 100ms orderbook coalesce + rAF flush (§5.3) |
| Quote refresh p99 ≤500ms | Dedicated Quoting task on 500ms interval, no Mutex (R-03), mpsc order pipe |
| Order placement p99 ≤50ms | Paper sim latencies ≤20ms by construction; instrumentation path exists for phase-2 |
| Signal compute p99 ≤1ms | Pure-Rust signals, no I/O, criterion benchmark gate (T-43) |
| Fill reconciliation 100% | Never-drop `fill_persist` mpsc (ADR-003) + 5s reconciler |
| Memory ≤256MB | Bounded channels + ring-buffer stores; no unbounded growth |
| Cold start ≤5s | No model load in default build (ADR-006); parallel WS connect |
| Unit suite ≤30s | Pure-logic unit tests, DB/Redis behind `--features integration` |

---

## 8. Security (§15, MVP subset)
**Control-plane guard (H-S1):** outermost middleware rejects (403) a request whose `Host` is not in `dashboard.allowed_hosts`
(DNS rebinding) and any non-preflight request whose `Origin` is present but not in `dashboard.allowed_origins` (CSRF, covers POST and
the `/ws` upgrade); CORS answers only allowlisted origins. A request without `Origin` (curl, probes) is not origin-checked and still
needs JWT + PIN for control. Secrets come from the git-ignored `.env`; compose publishes all ports on `127.0.0.1` and has no default
infrastructure passwords (H-S2).

S-04 (JWT 1h), S-05 (read-only + PIN-gated PAUSE/KILL/UNPAUSE/CLEAR-KILL only), S-06 (no eval/exec),
S-07 (serde strict parsing on all venue WS data), S-08 (sqlx parameterized), S-09 (`cargo audit`
in CI). S-01/S-02/S-03/S-10 (exchange API keys, IP whitelist, outbound firewall) are **N/A in
MVP** — no API keys exist anywhere (SPEC §6 non-goals); they re-enter scope in phase-2 live mode.

---

*MM Bot Architecture v1 (MVP) — single workspace, single process, paper execution in
shared_core, in-process broadcast bus to an Axum-served Next.js dashboard.*

---

## 9. Configuration keys changed by the hardening sprint

Authoritative file: `config/config.yaml`, loaded by `bot_core::config`. Limits are fractions of one capital base so the same file works for any pair; base-unit sizes are derived from the live mid each cycle (`GET /api/config` appends a `derived:` block).

| Key | Default | Meaning | Replaces |
|---|---|---|---|
| `risk.capital_usd` | 10000 | Paper capital per pair; equity base for daily loss and drawdown | (new) |
| `quoting.quote_notional_pct` | 0.05 | Quote size per side as a fraction of capital | `quote_size_eth` |
| `risk.max_position_pct` | 0.50 | Max abs(net position) as a fraction of capital (resting orders counted) | `max_position_eth` |
| `risk.daily_loss_pct` | 0.03 | Daily loss kill limit as a fraction of capital | `daily_loss_limit_usd` |
| `risk.max_drawdown_pct` | 0.20 | Drawdown from peak equity that kills | (unchanged name, now equity-based) |
| `risk.price_collar_bps` | 50 | Reject an order further than this from the venue mid | (new) |
| `risk.all_venues_down_kill_secs` | 30 | All venues without data for longer than this kills (range 1..3600) | (new) |
| `dashboard.allowed_origins` | localhost 3300/8080/8081 | CORS and Origin allowlist | (new) |
| `dashboard.allowed_hosts` | localhost, 127.0.0.1, [::1], compose names | Host allowlist (DNS-rebinding guard) | (new) |

The old keys are rejected at startup with an error naming the replacement. Environment: `MM_SYMBOL` (pair override per instance), `MM_MAX_CLOCK_DRIFT_MS` (clock-drift kill, default 30000), `MM_DEV_INSECURE` (paper dev only), `CONFIG_PATH`.

## 10. ADR-S5: Polymarket paper rewards maker (`pm_bot`)

**Context.** S4-P01 found one positive line: Polymarket liquidity rewards. S5 moves the Python replay into the platform as a live paper bot. Constraints: the `bot` / `bot-btc` paper runs must not be stopped or migrated mid-run, and the venue model (binary YES/NO, prices in [0, 1], rewards pool) does not fit the CEX `Venue` trait.

**Decision.**
- Separate binary `pm_bot` (`crates/bot_core/src/bin/pm_bot.rs`), code in `crates/bot_core/src/polymarket/` (`types`, `book`, `connector`, `paper`, `rewards`, `strategy`, `selector`, `store`, `engine`). It reuses only `shared_core` config/secrets checks and the `dashboard_api` server pieces; no shared mutable state with `mm_bot`.
- Compose service `pm-bot`, port 127.0.0.1:8082, config `config/polymarket.yaml` (`PM_CONFIG_PATH`). Same `JWT_SECRET` as the main API, so the :8080 login token is accepted; the dashboard page `/polymarket` talks to :8082 directly (REST + msgpack WS `pm_state` 1 Hz, `pm_fill`, `pm_event`). Host/Origin allowlists as in section 8.
- **Paper only by construction**: public CLOB REST (`/rewards/markets/multi`, `/book`) and market WS; there is no order-entry, signing or wallet code in the binary.
- Data flow: WS task -> `WsIn` mpsc -> engine (single owner of books, paper quotes, inventory, guards) -> `Row` mpsc -> batched writer (2 s, multi-row INSERT). Selector loop rescans every 6 h on a watch channel; the asset watch drives WS resubscription.
- Schema = migration `20260101000018_polymarket` (`pm_markets` + hypertables `pm_book`, `pm_prints`, `pm_quotes`, `pm_fills`, `pm_rewards`, `pm_risk_events`, `pm_pnl`). `pm_bot` applies the file itself via `raw_sql` on start (every statement `IF NOT EXISTS` / `if_not_exists => TRUE`, a test enforces it) instead of the sqlx migrator, so the running `mm_bot` binaries never see an unknown migration version; their next rebuild applies the same file through the migrator as a no-op.
- Every paper row carries `run_id` (UTC start time), so restarts never mix runs in reports.
- PM-04: a restart does not flatten the paper book. Migration `20260101000031_pm_positions` (applied by `pm_bot` the same way) holds one row per market (`inv`, `cost` basis, `cash`), upserted on every fill and re-sent each minute; on start `pm_bot` reads the rows with `inv <> 0` (joined with `pm_markets`) and restores those markets before the first selection. A side stopped by the trend guard is recorded in `pm_quotes.reason` as `trend` (the cap and the reward band stay `cap_or_band`).

**Consequences.** One more container and port; the page needs :8082 reachable from the browser (localhost only). Rewards accrual is a lower bound (the displayed crowd is treated as one maker); fills are queue-aware but cannot see hidden size.

## 11. ADR-S6: market-making coin screener (`screener`)

**Context.** S4-L01: long-tail spreads (28-46 bps on Gate) are real but 5 s markout takes back 10-29 bps, and only one
of three coins was positive after the 10 bps maker fee. Picking coins by quoted spread is wrong; the selection number
is the measured `edge + markout - fee` of passive fills, per coin, per venue. The owner wants it daily and intraday for
tier-2 venues (Gate.io, MEXC) with Binance as the baseline, as a page of the terminal.

**Decision.**
- Separate binary `screener` (`crates/bot_core/src/bin/screener.rs`), code in `crates/bot_core/src/screener/`
  (`venues`, `metrics`, `collector`, `store`), API in `crates/dashboard_api/src/screener.rs` on 127.0.0.1:8084, page
  `/screener`. Same pattern, JWT secret and Host/Origin guard as `pm_bot` (section 10). No shared state with the bots.
- **Public REST polling only** (no WS): one code path for three venues (MEXC's spot WS is protobuf-only), trivially
  bounded load, and the screener needs 1 s book resolution for 5 s / 30 s markouts, not tick data. Per venue: K
  concurrent sampling slots; a slot samples one coin for W minutes (depth 50 levels every 1 s, trades since the last
  id every 2 s), then computes the window metrics and moves to the next coin. Scheduler: new listings first, then the
  least recently sampled candidate (restarts resume from the DB). Universe = USDT spot pairs above a 24 h volume
  floor, no stablecoins / leveraged tokens, refreshed every 30 min; Binance = top-N by volume as the baseline.
- **Clock**: book and trade timestamps are put on the exchange clock (venue server time when the response carries
  it, else local receive time + the measured offset from the venue's `/time` endpoint) - the host clock is seconds off
  (S4 finding), which would otherwise put prints ahead of the books.
- **Fill model** (S4-L01 rules at a 1 s cycle): one $q order per side at the touch, back of the displayed queue,
  re-joins on a new touch price, `queue = min(queue, displayed)` while the price holds, prints at our price eat the
  queue first, prints through our price fill us, fills capped at the remaining order size. Edge vs the mid at the
  fill; markout = mid move at +5 s / +30 s signed for the maker; net = edge + markout - maker fee. All averages are
  notional-weighted and stored as sums + weights so windows aggregate exactly into the daily table.
- **Fees**: per-symbol maker fee where the venue publishes it (MEXC `makerCommission`, Gate pair `fee`), else the
  config value per venue (Binance 10 bps, VIP0, no BNB discount). Retail tier, the honest default (S4 lesson 1).
- **Storage** (migration `20260101000019_screener`, applied by the binary via `raw_sql` like 018): `scr_coins`
  (universe, listing time, 24 h stats), `scr_samples` (hypertable, one row per coin window), `scr_daily` (rollup per UTC
  day, refreshed every 10 min for today and yesterday). Rolling 1 h / 6 h / 24 h rankings aggregate `scr_samples` on
  request; `day` reads `scr_daily`.

**Consequences.** A coin is seen a few windows a day, not continuously: numbers carry `windows` / `fills` so thin
samples are visible and filterable. 1 s book polling misses sub-second book changes (the queue model is coarser than
S4's 250 ms) and REST trades can be lost on very busy pairs (flag `trades_lost`). Listing age comes from Gate
`buy_start` or the first daily kline (Binance / MEXC; >= 1000 days shows as old).

## 12. ADR-S6-ARB: live arbitrage monitor (`arb_bot`)

- **Context.** S4 research showed cross-exchange arb closed at retail fees on historical data; the owner wants it
  watched live with honest costs.
- **Decision.** Separate binary `arb_bot` (`crates/bot_core/src/arb/{math,stats,engine,funding,store}.rs`), reuses the
  bot's public Binance/Coinbase/Kraken connectors (one `Bus` per symbol), evaluates every 50 ms: cross edge walked
  through depth at the configured size minus both taker fees and a latency haircut (fixed + z sigma sqrt(latency/tick)),
  zero-fee what-if, triangular (both cycles), Binance/Bybit/OKX funding + basis + net carry (REST, 30 s). Paper
  "would-trade" log re-prices each signal after the latency. Storage: migration 020 (`arb_*` hypertables, 30 d
  retention). API `dashboard_api/src/arbitrage.rs` on :8083 (REST + msgpack WS, JWT shared with :8080), page `/arbitrage`.
- **Consequences.** No keys, no orders, no live mode path at all. Runs in its own compose project (`mm-arb`) with its own
  DB so the main schema is untouched. Findings: `research/s6_arbitrage/NOTES.md`.

## 13. Platform services: recorder, terminal, strategy host

The decisions are in [`docs/platform/BLUEPRINT.md`](platform/BLUEPRINT.md) (ADR-P1 to P9). This is the map. Code: `crates/bot_core/src/platform/`.

| Service | Port | Job | Tables |
|---|---|---|---|
| `platform` | 8085 | Records public data of Binance USD-M, Bybit, OKX, Gate and MEXC; instrument catalog; data quality | `pf_*` (migration 021) |
| `terminal` | 8086 | Manual paper orders and alerts on Binance USD-M | `tm_*` (022, 034) |
| `strategy-host` | 8087 | Strategy instances on public data of spot and perpetual venues | `tm_*` for orders and fills, `st_*` (023) |

**Shared parts.** `connectors/` turns venue messages into one event type. `exec/` is the paper engine (queue position, latency, fees) and the only order execution of these services. `account/` puts a risk gate in front of it.

**Manual terminal.** `terminal/` is the order engine of the owner's paper account, the API is `crates/dashboard_api/src/terminal.rs`.
- Order types: limit, market, stop (market) and stop-limit; time in force GTC, IOC, fill-or-kill, post-only. A stop-limit triggers on the last trade price and then is a limit order. Fill-or-kill is cancelled without any fill unless the book within its limit holds all of it (`exec/paper.rs`).
- Unless `stop.required` is set to `false`, every position has one protecting stop (`account/stops.rs`, `exec/paper/protect.rs`). An order may name its price; without one the default distance is used (0.1 % for the symbols in `risk.majors`, 0.3 % for others). The stop only reduces, follows the size of the position, ends with it, and can be moved but not cancelled. The risk gate never refuses or delays it. The settings are the `stop:` section of `config/terminal.yaml`; strategy instances do not have it.
- Alerts (`terminal/alerts.rs`): a price, a level with a distance, or a density (`indicators/density.rs`) that stands near the price. Each is stored with the last price it saw, fires once and then waits to be armed again. An alert never sends an order. An armed one keeps the feed of its symbol open within the limits of `watch`.
- Density screener (`terminal/density_scan.rs`, off by default): its own task and two sockets (`@depth20@500ms` and `@aggTrade` of the top symbols by 24 h volume), away from the engine loop; the only REST cost is one `ticker/24hr` an hour. The book task of an open symbol gives it the full book once a second. A wall is a row several times the median one and above a USD limit; state is in memory, served by `GET /api/tm/scan`, and staleness is decided at the request. Eaten or pulled is told only of a wall that stood 10 s and went while book and trades were both coming.
- An order is stored as its request. An image from before these two order types cannot read stored fill-or-kill or stop-limit orders (`docs/RUNBOOK.md` section 17).

**Strategy host.**
- `runtime/core.rs` is a synchronous core per instance. It takes every input with an explicit time and does no I/O, so live and replay run the same code.
- `runtime/host.rs` feeds the cores, stores an order before it executes it, and cuts off an instance that falls behind.
- `runtime/portfolio.rs` and `runtime/kill.rs` hold the limits over all instances and the kill switch. The kill state in memory decides; the database keeps it over restarts.
- `runtime/restore.rs` compares the account with its stored fills at the start. If they differ, the instance is killed and nothing is repaired.
- `runtime/health.rs` lets orders only reduce while a venue clock cannot be trusted or an instrument does not trade.
- `runtime/stats.rs` gives live and replay the same statistics.
- `runtime/fence.rs` keeps one host per database: a host writes only while it holds the host lock (section 13.1).
- `strategies/` has the plugins: `probe`, `mm`, `grid`, `cvd_div`, `pairs`, `mm_pro`, `fbo`, `brk`, `absorb`, listed in `strategies/registry.rs` (`ALL`). Adding one: `docs/RUNBOOK.md` section 15.6.

**Replay.** `replay --capture` repeats the exact inputs of a live run and fails unless the digest of the decisions is equal. `replay --from --to` runs an instance over recorded rows.

**Paper only.** None of these binaries has keys, an account login or a venue order call. `strategy_host` refuses any other execution mode.

### 13.1 Runtime: who does what

All of it is `crates/bot_core/src/platform/runtime/`; the binary is `bin/strategy_host.rs`, the API is `crates/dashboard_api/src/strategies.rs` (port 8087, JWT of the main API, PIN for start / clear-kill / lifecycle).

```text
 venues (public WS) -> connectors -> run_feed (stamps every event and a 100 ms tick once)
                                        |  fan-out, one queue per instance (`queue` messages, else cut off + resync)
                                        v
   Runner per instance: Enforcer (kill) -> InstanceCore.step(Input) -> intents
        |                                       |  strategy.on_event -> Ctx outbox -> Account (RiskGate) -> PaperExecution
        |                                       v
        |        write-ahead: journal file (optional) or st/tm store -> resume_screened (Portfolio, Health, Desk) -> venue (paper)
        v
   Stats (equity, P&L split, markouts)  -> st_equity / st_markouts / st_snapshots / st_events
```

| Module | Job |
|---|---|
| `core.rs` | `InstanceCore`: the synchronous step function. Ordered `Input`s in, orders and events out; same inputs give the same orders, fills and `digest()`. No I/O |
| `strategy.rs`, `ctx.rs`, `event.rs`, `params.rs` | The plugin contract (`Strategy`), its only door to the world (`Ctx` reads `World`, writes `Outbox`), events, declared parameters (validation, defaults, JSON schema for the API) |
| `config.rs` | `InstanceCfg` / `LimitsCfg` / `KillPolicy` (one file per instance) |
| `host.rs` | Live `StrategyHost`: `run_feed`, one `Runner` task per instance, write-ahead of orders, stale / late-data handling, `admit` (registration and block reasons), `HostCfg` (refuses anything but paper) |
| `journal.rs`, `store.rs` | Write-ahead of the orders of a step (local file, then `tm_orders` as `pending` rows; or one database commit per step), results stored after their row; persistence of `st_*` |
| `portfolio.rs`, `kill.rs` | Limits over all instances (gross exposure, total daily loss) and the kill `Desk`: state in memory, `run_switch` (kill file, 1 s), `run_ledger` (storage, alerts) |
| `health.rs` | Venue clock trusted? Instrument trading? Otherwise orders may only reduce; cancels always pass |
| `restore.rs` | Warmup, compare account with fills, load snapshot, new generation, close orders that did not survive; closing-only start of a killed instance with a position |
| `fence.rs` | The host lock (a PostgreSQL advisory lock on its own connection) and the only way the writers open a transaction, so nothing is written without the lock |
| `control.rs`, `records.rs` | What the API asks for and shows; history pages (keyset, newest first) and the wishes of the owner |
| `stats.rs`, `latency.rs` | One `Stats` for live and replay; latency of the order path (queue / decide / send / total, p50 / p99 / max every window) |
| `capture.rs`, `replay.rs`, `source_pf.rs`, `source_md.rs` | Capture file of the exact core inputs; `ReplayHost` and `HistoryHost`; replay sources over `pf_*` and over the `bot` recording (`md_*`) |

**Orders have one road.** Every order goes through `Account::place` (or `cancel_replace`), that is the risk gate, then the paper engine. A test checks there is no other path. The strategy never executes anything: it queues requests, the core drains them, the host stores them and only then calls `resume`.

**Failure behaviour.** A database that fails stops new orders, never cancels. An instance that falls behind its queue is cut off, marked stale and resynced by the next book. One instance in trouble blocks only itself. Anything wrong with the host as a whole (a guard task such as the kill switch ended, a feed closed, the API or an instance task ended) ends the process before it trades blind; compose restarts it and the restore runs.

**The host lock and a database outage.** The host takes an advisory lock at its start and checks the connection that holds it every second. Writers open their transactions only through `Db::begin`, which fails when the lock is not held and checks the lock session again as part of `BEGIN`. Reads are not restricted. When the connection is lost, the host goes on without its database:
- Market data, fills of open paper orders, the stale-data watchdog, cancels and the kill switch work as before. The kill state is in memory.
- Every new order is refused, also a reducing one, so the closing order of a kill waits. It is tried again (after 1 s, slowing to one attempt in 10 s) and goes through once the database takes writes.
- Results wait in memory or in the journal and are stored afterwards. If the process stops first, the next start stores what the journal holds.
- `/api/health` answers 503 with `"storage": "missing"`; history pages, start and lifecycle changes answer an error.

The host takes the lock back by itself when no other host ran in between. It ends without another write when another host holds the lock, another host started meanwhile, or the generation of an instance is not the one this process gave it. A database that is unreachable at the **start** of the host ends the start, and compose tries again.

### 13.2 Tables

| Table | Migration | Content | Retention |
|---|---|---|---|
| `pf_book`, `pf_bbo`, `pf_trades`, `pf_funding`, `pf_mark`, `pf_oi`, `pf_liquidations`, `pf_gaps`, `pf_clock`, `platform_instruments` | 021 | Recorded public data (hypertables), measured clock offsets, holes, instrument catalog | `pf_book`, `pf_bbo`: 30 days in the migration; on the live database the `pf_book` window was raised to 180 days on 2026-12-16 (TimescaleDB job 1028, `alter_job`, not part of the migration; details in `research/lab/DATA.md`), `pf_bbo` stays at 30 days; others none |
| `tm_accounts`, `tm_orders`, `tm_fills`, `tm_positions`, `tm_risk_days`, `tm_events`, `tm_journal`, ... | 022, index in 024 | Paper accounts, orders, fills, positions and risk days. The strategy host uses the account `st:<instance>` (`st-host` for the daily window of all instances) | none yet |
| `tm_alerts` | 034 | Alerts of the manual terminal: rule, last seen price or walls, when armed, when and why fired | until the owner deletes them, at most 50 per account |
| `st_instances` | 023 | One row per instance: config, `params_hash`, `lifecycle` (candidate / paper / retired), `desired_state`, `generation`, `killed`, `kill_reason` | |
| `st_snapshots` | 023 | Latest strategy state per instance (restore) | one row each |
| `st_events` | 023 | Append-only log (host_start, kill, kill_cleared, lock, panic, late, position_left, latency, ...) | none |
| `st_equity` | 023 | One point per instance and minute: equity, realized, unrealized, fees, funding, equity at retail fees, `detail` (incl. refusals by code) | none |
| `st_markouts` | 023 | Mid move 5 / 30 s after each passive fill | none |
| `st_host` | 023 | The global kill (one row at most) | |
| `lab_*` | 025 | Lab hypotheses, runs, results (Phase F4, not used by the host) | |

The host applies `023` itself at start (idempotent `IF NOT EXISTS`), like 018-022. `alerts` (older table) gets one row per kill episode. `pf_trades` and `tm_*` grow without limit; their retention is a later task.

### 13.3 The clock rule

- **No wall clock in a strategy.** Time is `ctx.now()`, the runtime clock. A test scans every plugin and the code it imports (`signals`, `regime`, `quoting`, `platform/indicators`) for `Utc::now`, `Instant::now`, `SystemTime`, randomness, hash maps and `std::fs`; places that are allowed are listed and reviewed (`REVIEWED` in `runtime/strategy.rs`).
- **Runtime clock = receive time + measured venue offset.** `pf_clock` and the connectors measure the offset of each venue (venue `/time` against our clock); the Docker VM was seen about 9 s off, so the exchange timestamp alone is never used for staleness. In replay the same value is rebuilt from `ts_local` plus the stored offset (`source_pf.rs`); tables without `ts_local` (funding, mark, open interest) use the exchange time.
- **Never backwards.** The clock of an instance never goes back. After a step back of the wall clock the stamps of one source go on at half the speed of the monotonic clock until the wall clock is reached again (never back, never stopped), so orders, cancels and the closing order of a kill still arrive. A step forward is followed at once. One such clock per source, so venues with different clocks do not push each other.
- **Late data is dropped.** Market data whose venue time is more than `stale_ms` behind (or ahead of) our clock is dropped; the `late` alarm (WARNING) comes once per episode after the lateness lasted `stale_ms`. A venue clock further than `health.max_clock_offset_ms` (30 s) off, or of unknown offset, lets only reducing orders pass.
- **Replay equals live.** The host stamps every input once; a `capture` of the inputs replayed by `replay --capture` must give the digest of the live run. Parity of `mm` against the old engine: decisions on the golden windows 99.9981 % equal after F3-26 (`research/f3_parity/REPORT.md`); the closed-loop gate L3 did not pass on the number of orders (-7.4 %, the fill model is different by design).
- **Result of the 24 h exit run (F3-V04): 24 h in one piece were not reached; the owner accepted 56.6 h in sum over nine starts on
  2027-01-01** (longest 19.42 h, build f553e9d). All eight restarts, one of them after a power loss, restored position, realized and fees
  equal to the fills. Not tested: effects that only show after a full day in one process. The acceptance script prints FAILED for this
  run; its rule and thresholds were not changed. The host never ended by itself: the breaks were restarts of the PC and of Docker.
  Funding that settles while the host is down is reported, not booked, and nobody watches positions then. Three market maker
  instances were stopped by their 20 % drawdown guard during the run.
