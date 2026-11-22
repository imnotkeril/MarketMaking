# MM Bot — MVP Spec (Paper Trading)

> Thin scoping layer on top of `MM_BOT_V2.md` (the "master ТЗ", referenced below as **§N**).
> Master ТЗ is authoritative for architecture, modules, data models, design system, code
> standards, and NFRs. This document defines: what ships in MVP, what's deferred, and the
> one genuinely new subsystem — the paper-trading simulator.

---

## 1. MVP Boundary

| Area | In MVP | Phase 2 | Master ТЗ ref |
|---|---|---|---|
| **Trading mode** | Paper trading: live public market data, simulated fills, simulated orders | Live execution via real venue API keys | §7, §16 |
| **Venues (data)** | Binance, Coinbase Advanced, Kraken — public WS feeds only | Same venues, authenticated trading endpoints | §7.1–7.3 |
| **VenueClient trait** | Implemented; `PaperVenueClient` is the only impl | `BinanceLiveClient`, `CoinbaseLiveClient`, `KrakenLiveClient` drop-ins | §7.1 |
| **Market Data Manager** | Full: WS feeds, L2 agg, tape, reconnection, stale detection | — (already complete in MVP) | §5.1 |
| **Signal Engine** | Full: CumDelta, OFI, Momentum, VolAccel, LargePrint | — (already complete in MVP) | §5.2 |
| **Regime Classifier** | Rule-based fallback (§5.3) is default. PyO3/GMM path compiled behind `ml` cargo feature, off by default | Train GMM model, enable `ml` feature, swap in production model | §5.3 |
| **Quoting Engine** | Full: spread, inventory skew, sizer, 500ms cycle | — (already complete in MVP) | §5.4 |
| **Risk Manager** | Full: pre-trade checks, kill switch, position/drawdown/loss limits — operating on simulated positions | Same logic, real capital at risk | §8 |
| **Order Router** | Full routing/latency logic against `PaperVenueClient` instances (one per venue) | Same logic against live clients | §5.5, §7.1 |
| **P&L Accounting** | Full: realized/unrealized, spread capture, adverse selection — computed from simulated fills | — (already complete in MVP) | §5.6 |
| **Persistence** | TimescaleDB + Redis, full schema (§6.3) | — (already complete in MVP) | §6.3 |
| **Dashboard — Page 1 Live Trading** | All 15 panels (§9, Panels 1.1–1.15) | — | §9, Page 1 |
| **Dashboard — Page 6 System Health** | All 5 panels (§6.1–6.5 of §9) | — | §9, Page 6 |
| **Dashboard — global top bar + nav** | Full (§9.1, §9.2). Status dot includes paper-mode indicator (see §3 below) | — | §9.1–9.2 |
| **Dashboard — Pages 2,3,4,5,7,8** | Stub route only: "Coming soon" placeholder, present in nav | Full implementation per §9 | §9, Pages 2–8 |
| **Auth** | Single-user password login → JWT (1h). PIN for PAUSE/KILL. Dashboard read-only otherwise | Multi-user, refresh token rotation, roles | §15 (S-04, S-05) |
| **Alerting** | Log-only alert channel (structured `tracing` logs + Alert Log panel 1.15) | Telegram via Alertmanager | §2.1, §8.3, §16.3 |
| **Monitoring** | Prometheus + Grafana ship as compose services (Prometheus scraping wired) | Grafana dashboards built out | §16.1 |
| **Secrets** | `.env` file | HashiCorp Vault | §3.4, §15 |
| **Infra** | Docker Compose: bot, dashboard, timescaledb, redis, prometheus, grafana (running, dashboards empty) — on Windows 11 with Docker Desktop | — | §16.1 |

### MVP "done" definition
A single Rust bot process connects to 3 public market-data feeds, runs the full signal →
regime → quoting → risk → paper-order pipeline, persists everything to TimescaleDB/Redis,
and serves Page 1 + Page 6 of the dashboard live over WS/REST — with zero real exchange
API keys anywhere in the system.

---

## 2. Paper Trading Simulation Spec

This is the one subsystem not fully specified in the master ТЗ. `PaperVenueClient`
implements `VenueClient` (§7.1) per venue (3 instances: `PaperVenueClient::new(Venue::Binance)`,
etc.), wired into Order Router exactly as a live client would be — Order Router, Risk
Manager, Quoting Engine, and the dashboard are unaware they're talking to a simulator.

### 2.1 Inputs

`PaperVenueClient` subscribes to the same `Orderbook`/`Trade` broadcast streams that
`MarketDataManager` produces from the venue's public WS feed (§5.1). No separate data
source — paper fills are derived from the real, live trade tape.

### 2.2 Order Lifecycle

Identical state machine to live (§7.1 / Page 7 Audit Log lifecycle tracker):

```
CREATED → SENT → ACK → FILLED | CANCELLED
                    └─→ PARTIALLY_FILLED → FILLED | CANCELLED
```

- **CREATED**: `place_limit_order()` called by Order Router.
- **SENT**: order enters `PaperVenueClient` internal book, simulated placement latency
  timer starts (§2.4).
- **ACK**: after latency delay elapses, order is "resting" — added to the venue's
  simulated open-order book at (price, remaining_size). `place_limit_order()`'s
  `Result` resolves here with a generated `order_id` (UUID).
- **FILLED / PARTIALLY_FILLED**: triggered by the fill model (§2.3) on subsequent trade
  prints.
- **CANCELLED**: via `cancel_order()` / `cancel_all()` — resolves after the same
  simulated latency, removes the order from the resting book. Orders not yet ACKed
  when cancelled are cancelled immediately (no fill risk window).

All state transitions emit the same internal events used by the live path, so Page 7
Audit Log (phase 2) and the order-lifecycle data model (§6) work unchanged.

### 2.3 Fill Model

Only **resting, ACKed, post-only** orders can fill (matches §13.1 R-04 — post-only is
the only order type per §5.5).

On every incoming `Trade` (aggressive market print) on that venue:

```
if trade.side == Sell (aggressor sold, hit the bid)
   AND our resting bid exists
   AND trade.price <= our_bid.price:
       fill_size = min(trade.size, our_bid.remaining_size)
       emit Fill { side: Buy, price: our_bid.price, size: fill_size, ... }
       our_bid.remaining_size -= fill_size
       if our_bid.remaining_size == 0: order -> FILLED else -> PARTIALLY_FILLED

if trade.side == Buy (aggressor bought, hit the ask)
   AND our resting ask exists
   AND trade.price >= our_ask.price:
       fill_size = min(trade.size, our_ask.remaining_size)
       emit Fill { side: Sell, price: our_ask.price, size: fill_size, ... }
       our_ask.remaining_size -= fill_size
       if our_ask.remaining_size == 0: order -> FILLED else -> PARTIALLY_FILLED
```

Notes:
- Fill price = **our quoted price**, not the trade's print price (we're the passive
  side — standard maker-fill assumption).
- Partial fills are normal: a single resting order can receive multiple `Fill` events
  across multiple trade prints until `remaining_size == 0`.
- No queue-position modeling in MVP (we assume we're at the front of the book at our
  price level — optimistic fill assumption, documented as a simplification). Note this
  in the Page 1 description text / config comments so it's not mistaken for realism.
- A single incoming trade can only fill orders on the venue it printed on — no
  cross-venue fill leakage.

### 2.4 Simulated Latency

Per-venue, configurable in `config.yaml`, applied to both order placement
(CREATED→SENT→ACK) and cancellation (CANCELLED confirmation):

| Venue | Default placement latency | Default cancel latency |
|---|---|---|
| Binance | 5ms | 5ms |
| Coinbase Advanced | 12ms | 12ms |
| Kraken | 20ms | 20ms |

Implemented as `tokio::time::sleep` before resolving the `Result` in
`place_limit_order()` / `cancel_order()` / `cancel_all()`. This preserves the
latency-aware routing logic (§5.5 — "Routing priority by latency: Binance → Coinbase →
Kraken", venue pause on >200ms p50) so that subsystem is exercised end-to-end even
though no network call occurs. `latency_p50_ms()` returns a rolling average of these
simulated values (with optional jitter — see open question, none currently).

### 2.5 Simulated Fees (Maker)

Per-venue maker fee in bps, configurable in `config.yaml`, applied to every simulated
`Fill.fee`:

| Venue | Default maker fee | Basis |
|---|---|---|
| Binance | 0.0 bps (0%) | Binance VIP 0 / BNB-discount tier — many spot pairs run 0% maker |
| Coinbase Advanced | 0.40 bps (0.004%) | Coinbase Advanced Trade base maker tier (<$10k 30-day volume) — approximated; real schedule is tiered |
| Kraken | 1.6 bps (0.016%) | Kraken base maker tier (<$10k 30-day volume) |

```
fill.fee = fill.size * fill.price * (maker_fee_bps / 10_000)
```

These are **realistic config defaults for a low-volume account**, not hardcoded —
each is a `Decimal` field under `paper.fees.<venue>_maker_bps` so they can be tuned
without recompiling, and so phase-2 live mode can read the account's actual tier from
the same config shape.

### 2.6 What `PaperVenueClient` Does NOT Do

- No simulated taker fills, no IOC/market orders (post-only only, per §5.5).
- No simulated balance/margin tracking beyond what `PositionTracker` (§8) already
  computes from fills.
- No order rejection simulation (e.g., post-only would-cross rejection) in MVP — if
  this matters for realism it's a phase-2 addition; document as simplification.
- No partial-fill price improvement or adverse fill-price modeling beyond §2.3.

---

## 3. Auth for MVP

Per §15 (S-04, S-05), scoped to single-user:

- **Login**: one password, verified against the argon2 hash in the `AUTH_PASSWORD_HASH` env var
  (generate with `cargo run -p bot_core --bin hash_password -- <password>`).
  Successful login issues a JWT, **1h expiry**, signed with `JWT_SECRET` env var.
  No refresh-token rotation in MVP (re-login after expiry) — refresh rotation is
  phase-2 per §15 S-04.
- **Dashboard**: read-only for all REST/WS endpoints except two mutating actions:
  **PAUSE** and **KILL** (§9.1, §8.3).
- **PIN gate**: PAUSE and KILL each require a PIN entered in the confirmation modal
  (§11.1 `ConfirmModal.tsx`), checked server-side against `CONTROL_PIN` env var.
  JWT auth is still required to reach the endpoint; PIN is a second factor for these
  two destructive actions only. No PIN = no other endpoint requires it.
- Everything else (S-05): no mutation endpoints exist beyond PAUSE/KILL/UNPAUSE and
  CLEAR-KILL (same PIN gate; added with the persistent kill, H-B16).
- **Boot checks (H-S1)**: `JWT_SECRET` shorter than 32 bytes or a known dev value, or a trivial
  `CONTROL_PIN`, stops the boot unless `MM_DEV_INSECURE=1` (local paper only, never with live mode).

---

## 4. Regime Classifier for MVP

- **Default path**: rule-based fallback exactly as specified in §5.3:
  - `vol > 80% annualized → CHAOTIC`
  - `|momentum| > 0.7 → TRENDING`
  - `else → RANGING`
  - Confidence value: fixed heuristic (e.g., distance from threshold normalized to
    [0.5, 1.0]) — implementation detail for the dev agent, documented in code.
- **PyO3/GMM path** (§5.3 primary): implemented but compiled only under a Cargo
  feature flag `ml`, **disabled by default**. Rationale: no trained GMM model exists
  yet (training requires historical data this MVP will start collecting). When `ml`
  is enabled without a model file present, `RegimeClassifier::new()` must fall back to
  rules automatically (not panic) — this fallback-on-missing-model behavior is itself
  part of MVP scope since §5.3 already specifies "fallback if Python unavailable".
- Feature vector computation (`[spread_bps, ofi, momentum, vol_accel,
  cum_delta_normalized]`, §5.3) is implemented regardless — needed by both paths and
  for future model training data collection.

---

## 5. MVP Acceptance Criteria

### 5.1 Connectivity & Data
- [ ] Bot connects to Binance, Coinbase Advanced, and Kraken public WS feeds
      simultaneously (orderbook + trade streams) for ETH/USDC (or venue-equivalent pair).
- [ ] Aggregated L2 orderbook (§5.1 price-level merge across 3 venues) renders correctly
      in Panel 1.12 within 250ms of a book update (§17 dashboard refresh lag).
- [ ] Reconnection: killing one venue's WS connection triggers exponential backoff
      (1s→2s→4s...) and the venue shows DEGRADED/DOWN in Panel 6.1 within one
      reconnect cycle; REST snapshot re-sync occurs on reconnect (§5.1, §7.3).
- [ ] Stale-data detection: if a venue stops updating for >500ms, Panel 1.1/1.8 show
      `STALE DATA` / `STALE WARNING` badges and quoting pauses for that venue (§5.4).

### 5.2 Signals & Regime
- [ ] All 5 signals (CumDelta, OFI, Momentum, VolAccel, LargePrint) compute on every
      tick and render in Panel 1.11 with correct ranges (OFI/Momentum ∈ [-1,1]).
- [ ] Regime classifier (rule-based) outputs RANGING/TRENDING/CHAOTIC + confidence,
      visible in Panel 1.10, and updates on the documented thresholds.
- [ ] With `ml` feature enabled and no model file present, classifier falls back to
      rules without panicking (logs a warning).

### 5.3 Quoting & Paper Execution
- [ ] Quoting Engine produces bid/ask every 500ms per venue, visible in Panel 1.8,
      reflecting `base_spread × regime.spread_mult` and inventory skew (§5.4, §8.2).
- [ ] `PaperVenueClient.place_limit_order()` for each venue resolves after the
      configured simulated latency (Binance ~5ms, Coinbase ~12ms, Kraken ~20ms),
      observable via Panel 1.13 per-exchange latency column.
- [ ] A resting paper bid fills (fully or partially) when a live `Sell`-side trade
      prints at or below our bid price on that venue; symmetric for asks — verified
      against the rule in §2.3 with size = `min(trade.size, remaining_size)`.
- [ ] Partial fills correctly reduce `remaining_size` and the order remains resting
      (PARTIALLY_FILLED) until fully filled or cancelled.
- [ ] Simulated fees applied per venue per §2.5 and reflected in P&L Panel 1.6
      "Fees Paid".
- [ ] Order lifecycle CREATED→SENT→ACK→FILLED/CANCELLED is observable end-to-end
      (via logs/internal events; full Audit Log UI is phase-2).

### 5.4 Risk & Kill Switch
- [ ] Pre-trade checks (§8.1, all 6) run and block order placement when any limit is
      breached; each check completes in <1μs (no I/O) — verified via a benchmark test.
- [ ] Manual KILL (dashboard button + correct PIN) cancels all open paper orders on
      all 3 venues in **<1 second**, sets `kill_switch = true`, and updates the top
      bar status dot to red within one WS tick (§8.3, §9.1).
- [ ] Manual PAUSE (correct PIN) stops new quote placement but does not cancel
      existing resting orders; incorrect PIN is rejected with no state change.
- [ ] Daily loss limit and max drawdown breach automatically trigger kill-switch
      behavior (simulated P&L crossing the configured threshold in a test scenario).

### 5.5 Dashboard
- [ ] Page 1 "Live Trading": all 15 panels (1.1–1.15) render with live data,
      WS-driven, msgpack-encoded (§10.1).
- [ ] Page 6 "System Health": all 5 panels (6.1–6.5) render, Component Status Grid
      shows live status for bot process, all 3 venue WS connections, TimescaleDB,
      Redis, Dashboard API.
- [ ] Global top bar (§9.1) shows live status dot, regime, uptime, fill count,
      net PnL, position %, PAUSE/KILL buttons with PIN modal.
- [ ] Navigation (§9.2) present on all pages; Pages 2,3,4,5,7,8 render a
      "Coming soon" placeholder and do not error.
- [ ] Login flow: correct password → JWT issued, dashboard loads; expired/missing
      JWT → redirected to login; WS handshake rejects missing/invalid Bearer token.

### 5.6 Persistence & Infra
- [ ] `docker-compose up` brings up timescaledb, redis, prometheus, grafana, bot,
      dashboard on Windows 11 + Docker Desktop without manual intervention beyond
      `.env` setup.
- [ ] `sqlx migrate run` creates all tables in §6.3 (fills, quotes_sent, signals,
      daily_pnl) as hypertables.
- [ ] Fills, quotes, and signals are persisted to TimescaleDB and survive a bot
      restart (data visible in dashboard after restart).
- [ ] Prometheus successfully scrapes bot metrics (target shows UP); Grafana service
      runs and is reachable (empty dashboards acceptable).

### 5.6a Hardening additions (post-MVP, implemented)
Not part of the original acceptance list; each is covered by tests (`docs/QA.md`).
- Kill is persistent: stored in `kill_state`, survives restart, lifted only by PIN-gated `clear-kill` (REST and dashboard button). Unreadable store at boot = start halted.
- Automatic kills: daily loss (`risk.daily_loss_pct` of `risk.capital_usd`), drawdown (`risk.max_drawdown_pct`), all venues down (`risk.all_venues_down_kill_secs`), clock drift (`MM_MAX_CLOCK_DRIFT_MS`), startup/resume reconcile mismatch.
- Pre-trade: position limit counts resting orders and allows reduce-only, price collar (`risk.price_collar_bps`), post-only never crosses the touch; cancels are never gated.
- New tables: `kill_state`, `order_events`, `risk_state` (migrations 009-011), plus manual `fills_archive` / `pnl_snapshots_archive`; `pnl_snapshots` (008).
- Behaviour note: PAUSE cancels the resting orders on all venues (engine mode `Paused` = cancel all, no quotes), which is stricter than the 5.4 wording "does not cancel".
- Known gap: the paper fill model has no queue position, so fills and P&L are optimistic (§2.6). Live-readiness gates are not passed; the project is paper-ready.

### 5.7 Testing & NFRs (measurable in paper mode)
- [ ] Coverage targets met per §14.3: `risk/` 100%, `signals/` 95%, `quoting/` 90%,
      `regime/` 90%, `routing/` 80%, overall 85%.
- [ ] Unit test suite (`cargo test`) completes in ≤30s (§17).
- [ ] Cold start (bot process ready to quote) ≤5s (§17).
- [ ] Signal computation p99 ≤1ms (§17), measured via benchmark/instrumentation.
- [ ] Quote refresh cycle p99 ≤500ms measured end-to-end in paper mode (§1.2, §17) —
      order placement latency NFR (≤50ms p99, §1.2/§17) is satisfied trivially by
      construction in paper mode (simulated latencies are all ≤20ms) but the
      measurement/instrumentation path must exist so phase-2 live numbers are
      comparable.
- [ ] Dashboard refresh lag ≤250ms (§17) — WS tick-to-render measured for Page 1.

---

## 6. Non-Goals (Explicit)

- **No real order placement** anywhere — `PaperVenueClient` is the only `VenueClient`
  impl; no live trading endpoints called.
- **No exchange API keys** of any kind (read or trade) — all market data comes from
  unauthenticated public WS/REST endpoints.
- **Dashboard Pages 2 (Strategy Analytics), 3 (Microstructure), 4 (P&L Attribution),
  5 (Session Replay), 7 (Audit Log), 8 (Configuration View)** — stubbed nav entries
  with "Coming soon" only; no panel logic, no backing data endpoints required for
  these beyond what Page 1/6 already produce.
- **Grafana dashboards** — the `grafana` compose service runs (per §16.1) but no
  dashboard JSON/provisioning is built in MVP; empty Grafana instance is acceptable.
- **Telegram alerting** — §8.3 step 5 and §16.3 step 6 ("Alert: Telegram") are
  replaced with structured log output + Page 1 Alert Log panel (1.15) only. No
  Alertmanager→Telegram wiring.
- **HashiCorp Vault** (§3.4, §15) — `.env` file is the only secrets mechanism in MVP.
- **Multi-user auth, refresh-token rotation, RBAC** — single hardcoded user from env
  vars only.
- **Queue-position-aware fill modeling, order-rejection simulation, taker
  fills/IOC orders** — see §2.6.
- **PyO3/GMM regime model training and deployment** — `ml` feature exists and
  compiles, but no trained model ships with MVP.

---

## 7. Open Questions

None outstanding — all MVP-scoping decisions were finalized in intake (see
"User decisions" in the build brief). Any new ambiguity discovered during
implementation should be raised to the architect/orchestrator rather than assumed.
