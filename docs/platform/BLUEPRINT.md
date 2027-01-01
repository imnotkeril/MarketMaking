# Platform blueprint (F0, draft 2026-12-07)

Status: draft for owner approval. Inputs: the platform roadmap, the strategy inventory, current code
(`crates/*`, `docs/ARCHITECTURE.md` ADR-001..S6-ARB). Companion docs: [STRATEGIES.md](STRATEGIES.md) (catalog),
[FEES.md](FEES.md) (fee/rebate map), [knowledge/](knowledge/README.md) (one note per strategy family).

Goal (owner, 2026-12-07): turn the paper MM bot into one trading platform where a new venue or a new bot is a
plug-in, the owner can trade by hand in a DOM/footprint terminal, and every idea goes through an honest lab before it
runs. **Skill, not profit. Paper only**: live gates G0-G11 of the trading-live router stay closed and unchanged.

## Status of the F3-00 addenda (F3-27, code column checked again 2027-01-01)

The five addenda (ADR-P1, P2, P3, P5, P9) were written before F3 and **accepted by the owner on 2027-01-01**. This section says how the code of F3 stands against them. Two limits of the acceptance: the gap of ADR-P2 stays open (the closed-loop comparison with the old engine missed its tolerance on the number of orders, and the live comparison is not finished), and ADR-P9 does not cover removing `bot` or `bot-btc`.

| Addendum | Against the code at `develop` (F3-27) |
|---|---|
| ADR-P1 `Execution` synchronous, clock-explicit; two paper engines | As described: `platform/exec/paper.rs` (`PaperExecution`) for the platform, `PaperVenueClient` for `bot`. Since then fill-or-kill and stop-limit orders were added, which the addendum names as absent |
| ADR-P2 one `InstanceCore`, `restore`, runtime clock, parity on four levels, plugins own their indicators | As described (`runtime/core.rs`, `restore.rs`, ARCHITECTURE section 13.3). Parity: L2 (decisions on golden windows) passed, 99.9981 %; **L3 closed loop not passed** on the number of orders (`research/f3_parity/REPORT.md`); L4 (live) still open: the two windows measured on 2026-12-16 are outside tolerance |
| ADR-P3 plugins as modules, `replay --instance`, `backtest` unchanged | As described: `platform/strategies/` has nine plugins (`probe`, `mm`, `grid`, `cvd_div`, `pairs`, `mm_pro`, `fbo`, `brk`, `absorb`); `lab_*` tables exist since migration 025 (F4) |
| ADR-P5 sub-account per instance, host-level gross and daily loss, locks and kills | As described (`runtime/portfolio.rs`, `kill.rs`); per-instance daily loss also locks until UTC midnight. "Mandatory stop on every position" for `ManualTrader` is implemented since (`account/stops.rs`, on unless `stop.required` is `false`) |
| ADR-P9 own binary and service `strategy_host` on 127.0.0.1:8087; `bot` / `bot-btc` stay | As described (`docker-compose.yml` service `strategy-host`); retiring `bot` / `bot-btc` is not done and needs the owner |

## 1. Where we start (as built)

| Piece | Today | Limitation for the platform |
|---|---|---|
| `shared_core::venues::VenueClient` | one trait = market data + post-only limit orders; impl `PaperVenueClient` | spot only, post-only only, no market/IOC/stop orders, no positions/margin/funding, `Venue` enum hard-codes Binance/Coinbase/Kraken |
| `bot_core::market_data` | Binance/Coinbase/Kraken public WS -> `Bus` (typed broadcast) | connectors are MM-bot specific; no perps streams (funding, OI, mark, liquidations) |
| `bot_core::quoting` + `risk` | the MM strategy (121 KB engine) wired straight into the bus | strategy, risk and execution are one code path; a second strategy means a second binary |
| `pm_bot`, `screener`, `arb_bot` | separate binaries, own connectors, own stores, own ports (8082-8084) | each product re-implements connectors, fee config, persistence, API glue |
| `bin/backtest.rs` + `research/` (Python) | replay of recorded books/trades; Python research per sprint (`s2`..`s6`) | fill logic duplicated between Rust paper venue and Python replays (R56) |
| Dashboard (Next.js) | read-only panels, WidgetGrid, msgpack WS, pages /, /polymarket, /screener, /arbitrage | no order entry (ADR-008: read-only + 2 PIN mutations), no DOM/footprint |

S4-S6 lessons that shape every decision below: fees decide the sign of every passive strategy; simulators lie in the
optimistic direction; only third-party money (rebates, rewards, LP fees > LVR) produced positive lines.

## 2. Target layers

```
 L4 Terminal (Next.js)   pages: Live MM | Terminal (DOM+footprint+tape) | Strategies | Lab | Screener | Arb | PM
        |  REST + msgpack WS (one API surface, per-page topics)
 L3 Runtime (Rust)       StrategyHost: N strategy instances -> RiskGate -> Execution (paper) -> Journal/PnL/Markouts
        |                Indicators (CVD, footprint, density, regime) shared by strategies AND the terminal
 L2 Data (Rust)          MarketData connectors -> normalized events -> Bus -> Recorder (TimescaleDB) + Catalog + DQ gate
        |
 L1 Venues               CLOB venues (CEX spot/perp, Hyperliquid, Polymarket, Kalshi) | AMM venues (Uniswap v3) | later options
 L5 Lab (Python + Rust)  hypothesis registry -> Rust backtest CLI / Python bar studies -> validation kit -> leaderboard
```

Rule of dependency: L1/L2 know nothing about strategies; L3 knows venues only through traits; L4 and L5 read through
the API / DB, never through connectors (R20).

## 3. ADRs

### ADR-P1: split the venue trait into MarketData + Execution, and add an Instrument model

**Context.** `VenueClient` mixes public data and order entry and is shaped for post-only spot MM. Perps, takers,
prediction markets and the manual terminal need more order types and position state; data-only venues (screener,
arb) need no order side at all.

**Decision.**
- `InstrumentId { venue: VenueId, symbol: String, kind: Kind }`, `Kind = Spot | Perp | Future | Option | Binary`.
  `VenueId` becomes a string-backed id from config (`binance`, `binance_usdm`, `bybit_linear`, `gate`, `mexc`,
  `hyperliquid`, `polymarket`, `kalshi`, ...) instead of the closed `Venue` enum. The old enum stays as a thin alias
  until the MM bot migrates (no flag day).
- `Instrument` metadata: tick, lot step, min notional, contract size/multiplier, quote and settle currency, price
  bounds (`[0,1]` for Binary), funding interval for perps, status. Loaded from the venue's exchangeInfo endpoint into
  the catalog (ADR-P6).
- `trait MarketData` (public, no keys): `instruments()`, `server_time()`, `subscribe(Stream)` where
  `Stream = Book(depth) | Trades | Bbo | Funding | MarkIndex | OpenInterest | Liquidations`. Each connector declares
  which streams it supports; the catalog shows the matrix.
- `trait Execution`: `submit(OrderRequest) -> ack`, `cancel`, `cancel_all`, `amend`, `open_orders`, `positions`,
  `balances`, `events() -> Stream<ExecEvent>` (`Ack | Reject | PartialFill | Fill | Cancelled | Expired`).
  `OrderRequest { client_id, instrument, side, qty, kind: Limit{px} | Market | StopMarket{trigger} | StopLimit{..},
  tif: Gtc | Ioc | Fok | PostOnly, reduce_only }`.
- **Only one implementation of `Execution` exists in F0-F5: `PaperExecution`**, generic over any `MarketData`. It
  carries the S4-H01 honest fill profile: queue position for makers (back of the displayed queue, prints at our price
  eat the queue first, trade-through fills), taker fills walk the recorded book after a latency, partial fills, fills
  never exceed printed volume, fees from ADR-P4. Live `Execution` impls are out of scope (gates G0-G11).
- AMM venues (Uniswap v3) do **not** implement the CLOB traits: `trait AmmPool { quote(amount_in) -> out, events() }`
  with swap/mint/burn from logs; LP strategies use it directly (F5).

**Consequences.** One paper engine for every strategy and for the manual terminal; the screener/arb binaries can drop
their private connectors. Cost: the MM engine must be ported to the new traits (ADR-P2 migration path), and existing
recorder tables keep the old `venue` text column (values already strings).

**Addendum (F3-00, 2026-12-12, ACCEPTED 2027-01-01).** As built in F2, `Execution` is synchronous and clock-explicit (the caller passes
`now` and market events, events are returned, there is no event stream), without `amend`, `balances`, FOK or StopLimit; F3
keeps that form. Two paper engines still exist (`PaperVenueClient` for `bot`, `PaperExecution` for the platform) and differ on
prints through our price. Binance / Coinbase / Kraken spot join `MarketData` through an adapter over the old connectors.

### ADR-P2: Strategy plugin = synchronous, deterministic event handler hosted by the runtime

**Context.** "Drop in a bot" must give a new strategy risk, paper fills, persistence, A/B, backtest and a dashboard
page for free, and the same code must run in live paper and in replay (no duplicate fill logic, R56).

**Decision.**
```rust
pub trait Strategy: Send {
    fn meta(&self) -> StrategyMeta;                 // name, category, version, param JSON schema
    fn subscriptions(&self) -> Vec<Subscription>;    // instruments x streams x indicators
    fn on_start(&mut self, ctx: &mut Ctx);
    fn on_event(&mut self, ev: &Event, ctx: &mut Ctx);   // book/trade/funding/fill/timer/indicator update
    fn on_stop(&mut self, ctx: &mut Ctx);
    fn snapshot(&self) -> serde_json::Value;          // state shown on its dashboard panel, persisted for restore
}
```
- `Ctx` is the only door to the world: read books/positions/indicators, `ctx.submit(..)`, `ctx.cancel(..)`,
  `ctx.set_timer(..)`, `ctx.now()` (runtime clock: wall clock live, event clock in replay), `ctx.log/metric(..)`.
  No async, no I/O, no wall clock inside a strategy. Intents go through the RiskGate before they reach Execution.
- `StrategyHost` runs N instances (`instance_id`, params, instruments) in one process, one tokio task per instance,
  events delivered in order; a panicking instance is stopped and flagged, the host keeps running.
- Same `Strategy` object runs under `ReplayHost` (recorded events from TimescaleDB, event clock, `PaperExecution`)
  -> backtest = live paper on old data, by construction. A/A parity test per plugin: replay of a recorded day twice
  gives byte-identical fills; live-paper vs replay of the same window must match within the queue-model tolerance.
- `trait Indicator` (stateful stream -> value, same determinism rules) for CVD, footprint bars, density score,
  regime, OFI. Indicators are shared by strategies and by the terminal (L4 shows exactly what a plugin sees).
- Categories (from AL 6.1): `MarketMaking | Grid | StatArb | Carry | Directional | OrderFlow | Prediction | LP |
  Manual | Options`.
- Lifecycle state per strategy (R33): `candidate -> paper -> retired` (no `live` state while gates are closed).
- **Manual trading is a plugin** (`ManualTrader`): terminal hotkeys become intents of this instance, so the owner's
  hand trades get the same risk gate, paper fills, fees, journal and stats as bots.

**Migration of the MM engine.** Wrap, then refactor: F3 step 1 adapts the existing `QuotingEngine` behind the trait
(it already plans requotes from inputs: `plan_requote`, `RequoteInput`), runs A/A against the current `bot`
container on the same day, and only after parity switches `bot`/`bot-btc` to the host. `pm_bot` follows (Binary
instruments), then `arb_bot` becomes a data-only plugin (no intents).

**Addendum (F3-00, 2026-12-12, ACCEPTED 2027-01-01).**
- Both hosts drive one synchronous `InstanceCore`; the trait gains `restore(snapshot)`, and `Event` gains refused, stale /
  fresh and locked / unlocked.
- "Backtest = live paper on old data" is exact only for a capture of the host's inputs. `pf_*` history is thinner than the live
  stream (books 1 s instead of 100 ms), so its replays are research estimates.
- Runtime clock = receive time + measured venue offset, never backwards; staleness uses the host's monotonic clock.
- MM parity is defined on four levels (refactor, decisions, closed-loop means over 8 windows, live) with fixed tolerances in
  the F3 plan phase, not on one day's P&L.
- Plugins own their indicator objects (same types as the terminal) instead of subscribing to host-level indicators.
- `ManualTrader` stays in the `terminal` service and shares the risk gate and account code (changes the ADR-P7 addendum).

### ADR-P3: Rust/Python boundary

**Decision.**
- **Rust**: everything that consumes live events or decides orders: connectors, recorder, indicators, strategies,
  risk, paper execution, replay/backtest engine, API.
- **Python**: research lab only: hypothesis studies on bars, validation statistics, reports, notebooks. Reads the DB
  (`research/common/mmdb.py`) and calls the Rust backtest CLI (`backtest --strategy <name> --params <json> --from
  --to --fee-tier <id>`) which writes a `lab_runs` row; never imports Rust (no PyO3 in the hot path; the old `ml`
  feature stays off).
- No Python strategies in the runtime. If a Python model is ever needed live, it publishes a signal into Redis/DB as an
  external indicator (out of process, timestamped, staleness-checked), never as an order source.
- Plugins are compiled in (one `strategies` crate, a static registry). WASM/dynamic loading is deferred: the owner is
  the only author, compile-time checks and clippy pedantic are worth more than hot reload.

**Consequences.** A new bot is a Rust module + params schema + registry line; the lab can test it on history before
it runs. The owner's Python projects are ported as Python only for the lab (validation kit, pairs statistics).

**Addendum (F3-00, 2026-12-12, ACCEPTED 2027-01-01).** Plugins start as modules in `bot_core::platform::strategies`, not as a separate
crate (that needs indicators and runtime split out of `bot_core` first). The replay CLI is a new binary `replay --instance
<yaml>`; the old `backtest` stays unchanged as the parity reference. `lab_runs` rows come with F4.

### ADR-P4: fee, rebate and funding model is data, not code

**Decision.**
- `config/fees/<venue>.yaml`: list of tiers `{ id, maker_bps, taker_bps, requirement, source, checked }`; negative
  maker = rebate. Per-instrument overrides (zero-fee pairs, promo pairs, Polymarket/Kalshi fee formulas) and
  per-product sections (spot, perp). Values and sources come from [FEES.md](FEES.md).
- Each strategy instance and each lab run picks a `fee_tier` per venue. **Every report prints two numbers: the chosen
  tier and the retail tier (VIP0, no token discount)**, so a rebate-dependent result is never mistaken for an edge.
- Perps: funding accrues on open positions at the venue's funding timestamps from the recorded `md_funding` series;
  it is a separate PnL attribution line (as fees are).
- Third-party income lines: Polymarket liquidity rewards, LP fees (Uniswap), maker rebates. PnL attribution
  (R32) sums: spread capture + inventory revaluation + fees/rebates + funding + rewards = total.
- Kalshi/Polymarket taker fees are formula-based (price-dependent): implemented as a `FeeFn` per venue, not a bps
  number.

### ADR-P5: risk is a host service, not part of the strategy

**Decision.** `RiskGate` checks every intent before Execution: per-instance limits (max position incl. resting
orders, max notional, price collar vs mid, order rate, daily loss **including fees and funding**, max drawdown),
per-account limits (gross exposure, leverage cap per instrument class), global kill switch + per-instance kill.
Rejections are events the strategy sees. Defaults for `ManualTrader` encode the owner's own rules (archive.md G):
daily loss lock 5 %, profit lock optional, leverage caps 5x alts / 20x BTC-ETH, mandatory stop on every position.
Open item carried from the handoff: the Live page showed ETH daily loss at 110 % of the limit with the kill switch
off; F1 starts by checking which basis `risk/manager.rs` uses (fees included?) before the logic is generalised.

**Addendum (F3-00, 2026-12-12, ACCEPTED 2027-01-01).** Each instance has its own paper sub-account and gate; a host-level check adds gross
exposure and total daily loss. Daily loss locks until the next UTC midnight; drawdown, panic policy and manual kill persist
until cleared with the PIN (the old `bot` treats daily loss as a persisted kill). The "mandatory stop on every position" for
`ManualTrader` is not implemented as of F2 and stays open.

### ADR-P6: data layer: catalog, perps streams, DQ gate

**Decision.**
- `instruments` table (catalog, R10): venue, symbol, kind, tick, lot, min notional, status, 24 h volume, median
  spread, depth at 10/50 bps, OI (perps), liquidity class `T1 | T2 | T3` (thresholds in config), refreshed every 30 min
  by a catalog task. Seeds: Stat-arb `get_top_assets`, Scalping `symbols.py` filters (perpetual only, no stablecoins,
  no dated contracts).
- New hypertables: `md_funding`, `md_mark` (mark/index/basis), `md_oi`, `md_liquidations` (Binance `forceOrder`,
  Bybit `allLiquidation`, OKX `liquidation-orders`), plus `md_bbo` for long-tail coins where full books are too heavy.
  Recording is opt-in per instrument (catalog flag), not "record everything".
- Every connector carries a measured clock offset (venue `/time`, as the screener does); events are stamped with
  exchange time and local receive time. **DQ gate**: a lab run or a strategy start refuses data with unknown clock
  offset, gaps above the configured limit, or recorder rows = 0 in a live smoke check (lesson: green fixtures, empty
  recorder). Host clock fix (Windows time sync) is an owner/devops action, the offset correction stays regardless.
- Cold tier (Parquet export by day) only when the DB size needs it; not in F1.

### ADR-P7: manual terminal

**Decision.** Same Next.js app, new `/terminal` route group. DOM ladder, footprint, tape and heatmap are canvas
components (React renders the frame, canvas draws rows); lightweight-charts stays for linked candle charts. A
terminal-specific WS topic sends book diffs at <= 20 Hz and trades aggregated per 50 ms per subscribed instrument.
Orders: the terminal session is unlocked once with the PIN (paper), then hotkeys send intents to the `ManualTrader`
instance (ADR-P2) through one REST/WS command channel with idempotency keys; the read-only rule of ADR-008 still holds
for every other page. Layouts, per-symbol DOM settings, drawings and the journal are stored server-side
(`terminal_layouts`, `terminal_symbol_settings`, `journal_entries`). Feature list and priorities = archive.md C1-C8,
"top ten".

**Addendum (F2-00, 2026-12-07).** The terminal runs as its own binary/service `terminal` (127.0.0.1:8086) instead of
inside `platform`, so terminal deploys never restart the recorder (the data asset). It reuses the F1 connectors for the
symbols on screen, reads history from `pf_*` and public klines, and owns `PaperExecution` + `ManualTrader` + RiskGate.
Order commands need the dashboard JWT plus a short-lived trade token obtained once with the PIN (`POST /api/tm/unlock`,
4 h) and an idempotency key. In F3 the StrategyHost hosts `ManualTrader` next to the other plugins. Planned in
phase F2.

### ADR-P8: lab and validation

**Decision.**
- `lab_hypotheses` (id, statement, data spec, params grid, created_at **before** the first run) and `lab_runs`
  (hypothesis, params, fee tier, data window, config hash, metrics, trades ref). The trial count used by the deflated
  Sharpe is `count(lab_runs where hypothesis = h)`, never a constant (fixes F2).
- Validation kit ported from mfv (purged walk-forward with `purge = max(window-1, horizon)`, moving-block bootstrap,
  delta-CI) + stat-arb BH-FDR + Backtester condition interface; newly written: deflated Sharpe (Bailey & Lopez de
  Prado, per-period Sharpe, raw kurtosis), PBO via CSCV. Each statistic gets a known-answer test and a "null must
  have variance" test (F1). The owner's old validation code (GQ `strategy_validation`, BacktestJP bootstrap) is not
  reused.
- Two engines: event replay (Rust, for anything that quotes or depends on queue position) and vectorised bars
  (Python, for directional/statistical hypotheses), both with the same fee tiers and "signal at t fills at t+1".
- Leaderboard: per strategy/hypothesis, OOS stats from forward windows only, retail-tier and chosen-tier PnL, DSR,
  PBO, trials, capacity note.

**Addendum (F4-17, as built, 2026-12-17).** Registry and evaluation live in `research/lab` (`lab new / run / eval / board`),
not in a Rust engine: the event engine is Python (`lab.engine.event`, 16000 USD deposit basis for hourly bps), the quote/queue
engine is the Rust `replay` binary driven through `lab.run` for plugin hypotheses (taker fills repriced at eval). One fold = one
UTC day, forward only. Verdict rule is fixed in `eval.py` (retail CI, DSR >= 0.95, PBO <= 0.2, q <= 0.10, >= 30 OOS trades,
parity for event kind). Runs against a scratch `LAB_DSN` are aux (trials, not data). First board (H01-H07): no `evidence`
verdict; H03 and H06 negative, the rest no evidence. Rules in `knowledge/validation.md`.

### ADR-P9: process and deployment model

**Decision.** One new binary `platform` (StrategyHost + connectors + recorder + catalog + API on :8080) grows phase by
phase; existing containers (`bot`, `bot-btc`, `pm-bot`, `screener`, `arb-bot`) keep running untouched until their
plugin reaches A/A parity, then their compose service is removed. Connectors are shared in-process (one Binance WS
for all instances). Ports, JWT, Host/Origin guards as today. Separate containers stay allowed for heavy or risky
components (lab jobs, replay batches).

**Addendum (F3-00, 2026-12-12, ACCEPTED 2027-01-01).** The StrategyHost is its own binary and service `strategy_host` (127.0.0.1:8087), not
part of `platform`, for the same reason as `terminal`: strategy deploys must not restart the recorder. Connectors are shared
inside the host, not across services. Reaching parity does not by itself remove `bot` / `bot-btc`: they also record `md_*`,
write `signals`, serve the dashboard login and feed the Live page; their removal is a separate, owner-approved task.

### Failure modes the runtime must handle (paper; live adds more under G-gates)

| Failure | Designed response |
|---|---|
| WS disconnect / stale book (> configured ms without update) | instance gets `MarketStale`, RiskGate blocks new intents on that instrument, PaperExecution cancels resting paper orders; resume after fresh snapshot |
| Sequence gap in depth diffs | resync from REST snapshot, mark gap in recorder (`md_gaps`), DQ gate excludes the window |
| Clock offset unknown or > limit | DQ gate blocks lab runs; latency metrics flagged |
| Strategy panic | instance stopped, `strategy_events` row, positions left to the per-instance kill policy (flatten by paper market or hold) |
| Host restart mid-run | instances restored from `snapshot()` + journal; paper orders reconstructed, never duplicated (client ids persisted first, G3 rule) |
| Venue maintenance / halted instrument | catalog status != trading -> no intents accepted |
| Funding timestamp while holding a perp position | accrual event from `md_funding`; missing funding print -> estimated from predicted rate, flagged |

## 4. Absorption plan of the owner's projects

| Source | Verdict | Goes to | Phase | Note |
|---|---|---|---|---|
| Statistical Arbitrage Pairs Screener | PORT algorithms | L5 Python stats (EG, half-life, Hurst, BH-FDR, net edge); later L3 `pairs` plugin in Rust | F3/F4 | fix R-03 Kalman scale, R-07 full-sample beta, F6 exit hysteresis; needs 2-leg paper + funding accrual |
| mfv-crypto-tail validation kit | PORT | L5 `research/lab/validation` | F4 (kit can start in F1 as tooling) | purged WF, block bootstrap, delta-CI, causality perturbation test |
| Scalping Screener Binance | PORT logic | L2 mover scanner indicator + L4 movers panel | F1/F2 | add "did the move continue" markout stats; drop PySide6 |
| Backtester (Statistical Chart Analyzer) | PORT pattern | L5 hypothesis type (trigger, success, horizon) | F4 | add FDR across conditions, costs |
| GridBot | PORT grid logic | L3 `grid` plugin | F3 | honest fills; inventory cap + trend stop; never open its `config.yaml` |
| Indicator (vol) | REFERENCE | L2/L5 feature formulas (Parkinson, GK, regimes), funding/OI field list | F1/F4 | lift formulas, not files |
| BacktestJP | REFERENCE | L5 ideas (capped hypothesis grid, MC trade resampling) | F4 | its bootstrap is miscalibrated |
| Stock Prediction ML, ML notebooks | REFERENCE | L5 leakage checklist, triple-barrier + meta-labeling recipes | later | ML module after F4 |
| Flash-crash notebook | REFERENCE | L2 venue tiering metrics (impact vs size, roundtrip cost) | F1 | catalog liquidity class |
| Archive: terminal configs (ATAS, CScalp, Tiger, SpreadFighter) | SPEC | L4 terminal feature list | F2 | archive.md C1-C8 |
| Archive: owner setups (CVD divergence, density bounce, breakout, false breakout) | SPEC | L3 plugins + L5 first hypotheses | F3/F4 | see STRATEGIES.md |
| DCA, Crypto_Invest_backtester, Quality Factor, Japan notebooks, xgboost dumps | SKIP | - | - | - |

## 5. Phase plan (refines the roadmap)

| Phase | Deliverables | Exit check |
|---|---|---|
| F1 Data + venues | `InstrumentId`/`Instrument`, `MarketData` trait; connectors Binance USD-M, Bybit linear, OKX swap (books, trades, funding, mark, OI, liquidations) + Gate/MEXC/KuCoin/Bitget spot via the trait; catalog task + `instruments` table; `md_funding/mark/oi/liquidations`; clock offset + DQ gate; `config/fees/*.yaml` from FEES.md; **MM fee-tier matrix**: replay/screener over venue x liquidity class x fee tier (retail, VIP, MM-program) | perps data recorded > 24 h with rows > 0 per stream; matrix report in `research/f1_fee_matrix/` |
| F2 Terminal v1 | `Execution` trait + `PaperExecution` (market/IOC/stop added), `ManualTrader`, `/terminal`: DOM ladder, tape, footprint, CVD/OI, linked charts, hotkeys, size presets, position calculator, daily loss lock, journal | owner trades paper by hand for a session; every fill appears in journal + PnL |
| F3 Runtime | `Strategy` trait, `StrategyHost`, `ReplayHost`, RiskGate generalised; plugins: MM (ported, A/A parity), grid, CVD divergence, pairs | 4 plugins running in paper; MM parity report vs the old `bot` |
| F4 Lab | hypothesis registry, validation kit, DSR/PBO, leaderboard page; owner setups as first hypotheses | leaderboard with honest stats for >= 5 hypotheses |
| F5 DEX + prediction | Hyperliquid perps venue, Uniswap v3 `AmmPool`, Kalshi connector, Polymarket as Binary instruments under the host | LP + prediction plugins in paper |

## 6. Open questions for the owner (decide before F1 starts)

1. F1 venue set: Binance USD-M + Bybit + OKX perps and Gate/MEXC spot (proposed) - or add KuCoin/Bitget now?
2. Recording budget: perps books for ~20 instruments (T1 + selected T2) or BBO-only for the long tail?
3. Terminal hotkeys: CScalp map as default (A/S limit at best, T/Y market, Space cancel all, 1-5 size presets)?
4. Fee tiers in the matrix: retail + 2 VIP steps + the venue's MM program (if public) - enough?
5. Merge order: keep `bot`/`bot-btc` running during F1-F2 (proposed) and migrate in F3?
