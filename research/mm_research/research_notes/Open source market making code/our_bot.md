# Our bot (E:\Main\Dev\Rust\MarketMaking): how each MM component is implemented today, and where open-source patterns would plug in

Scope: local code and docs only, read-only (nothing built or run). Citations are repo-relative `path:line` (root `E:/Main/Dev/Rust/MarketMaking`). State as of 2026-11-28: the bot is paused, paper only, no exchange keys (docs/BOT_SUMMARY.md:5-8).

## 1. Overall picture and economics (context for the report writer)

### Takeaway
A Rust tokio pipeline quotes ETH/USDT and BTC/USDT on Binance, Coinbase and Kraken from public WS data with simulated fills. It loses about 1-1.5 bps per fill net: roughly +2 bps edge at the fill against about -3 bps 5 s markout. Every anti-adverse-selection tweak so far has landed inside the 0.3 bps noise bar. The core parameters were never tuned, and there is no model-based quoting.

### Cited Findings
- Pipeline: 3 WS feeds -> signals (CumDelta, OFI, momentum, vol accel, large prints) -> rule-based regime -> quoting (spread x regime, inventory skew, sizer, 500 ms cycle) -> risk -> router -> paper venues -> P&L, markouts, attribution — docs/BOT_SUMMARY.md:13
- Economics: "~ -1 to -1.5 bps per fill net. Edge at the fill ~ +2 bps, 5 s markout ~ -3 bps". Per venue over 48 h, the 5 s markout net of fees is Binance -1.2, Coinbase -2.4..-3.2, Kraken -4.2..-4.8 bps. The doc adds that "Paper fills assume we are first in the queue, so real results would be worse" — docs/BOT_SUMMARY.md:20
- Experiment table. The adoption bar is >0.3 bps on both symbols vs an identical copy, and the A/A noise floor is ETH 0.30 / BTC 0.09 bps. Not adopted: microprice+OFI (sign flips by symbol), toxicity spread, venue offsets, inventory age, event-driven requote, lead-venue FV (+0.11/+0.08), lead-move pull (+0.29/+0.15) — docs/BOT_SUMMARY.md:22-37
- Open backlog items that map directly onto open-source features: S3-B04 parameter tuning (walk-forward), S3-B02 queue-aware paper fills, S3-T01 Avellaneda-Stoikov quoting, S3-B03 backtest-vs-live validation — docs/BOT_SUMMARY.md:39-46
- Proposed designs already written for these:
  - T-01 Avellaneda-Stoikov: r = fair - q·γ·σ²·τ, half-spread = γσ²τ/2 + (1/γ)ln(1+γ/k), k per venue, τ fixed (e.g. 60 s) — docs/PROPOSALS.md:102
  - F-02 queue model: queue_ahead taken from visible size at placement, decremented by trades at the price and pro-rata by size decreases, plus a "trade-through only" mode, run as two shadow accounts — docs/PROPOSALS.md:95
  - T-05 multi-level quoting — docs/PROPOSALS.md:106
  - F-07 hedge leg — docs/PROPOSALS.md:108
  - F-14 tuning with deflated Sharpe — docs/PROPOSALS.md:109

### Inferences
- The highest-leverage open-source ports are (a) a queue/fill model (hftbacktest-style) to make P&L honest, (b) a model-based quoting core (AS/GLFT) with intensity and volatility estimators, and (c) a parameter search harness on the existing backtest. The rest of the stack (risk, routing, recording, markout attribution) is comparatively mature.

### Gaps
- No live venue numbers exist (paper only), so no evidence on real queue position or real latency.

## 2. Quoting: fair value, spread, skew, size, requote cadence

### Takeaway
Quotes are linear and parameter-driven: centre = venue mid (optionally microprice/OFI/lead-venue adjusted), full spread = 10 bps × a 3-state regime multiplier, linear inventory skew capped at 25 bps, fixed USD notional × regime size multiplier. There is one level per side per venue, and a 500 ms timer plus a passive "keep the side the market moves toward" requote rule. `risk_aversion_gamma` is configured but never read.

### Cited Findings
- Engine formula doc: base_spread = base_spread_bps × regime.spread_mult; max_position = capital × max_position_pct / mid; skew = (net/max_position) × max_skew_bps; bid = mid - half - skew, ask = mid + half - skew; size = capital × quote_notional_pct / mid × size_mult — [crates/bot_core/src/quoting/engine.rs:5-12](../../../../crates/bot_core/src/quoting/engine.rs)
- Spread: `effective_spread` returns half = mid × (base_bps × mult / 1e4) / 2 — [crates/bot_core/src/quoting/spread.rs:14-20](../../../../crates/bot_core/src/quoting/spread.rs). A per-venue fixed bps offset is added unscaled — [engine.rs:501-504](../../../../crates/bot_core/src/quoting/engine.rs)
- Skew: `inventory_skew_bps = clamp((net/max)·max_skew, ±max_skew)`, subtracted from both sides. The comment notes that this is the AS reservation-price direction — [crates/bot_core/src/quoting/skew.rs:1-51](../../../../crates/bot_core/src/quoting/skew.rs)
- Size: `quote_size = usd_to_base(notional, mid) × max(size_mult,0)` — [crates/bot_core/src/quoting/sizer.rs:17-20](../../../../crates/bot_core/src/quoting/sizer.rs). It is rounded down to a lot step inferred from book sizes — [engine.rs:218-245, 1044](../../../../crates/bot_core/src/quoting/engine.rs)
- Per-venue decision path, `quote_venue_as` [engine.rs:983-1100](../../../../crates/bot_core/src/quoting/engine.rs):
  1. stale/missing book -> cancel + alert;
  2. divergence check vs nearest fresh peer (default 25 bps);
  3. fair = `lead_inputs` (mid, or lead-venue centre, then microprice/OFI);
  4. skewed quotes;
  5. toxicity widening;
  6. price-collar clamp;
  7. clamp to own touch (post-only never crosses);
  8. inventory-age touch join;
  9. `plan_requote` + `adjust_plan`;
  10. touch-margin clamp, tick rounding, send.
- Requote rule (`plan_requote`): a side keeps its price unless it is missing, fell behind by more than `requote_threshold_bps`, was run through by more than a half-spread, or the quote is older than `max_quote_life_ms` — [engine.rs:127-173](../../../../crates/bot_core/src/quoting/engine.rs)
- Cadence: `tokio::time::interval(cycle_interval_ms)` (500 ms). The optional event path requotes on every book update, paced by `min_requote_ms` and a per-venue order budget — [engine.rs:823-843, 915-931](../../../../crates/bot_core/src/quoting/engine.rs); [crates/bot_core/src/quoting/event_requote.rs:1-45](../../../../crates/bot_core/src/quoting/event_requote.rs)
- Order placement is cancel-all-then-repost for the venue (`CancelAllVenue`, then two post-only Places). The code comment says "The paper venue has no queue position, so re-posting an unchanged side at the same price loses nothing" — [engine.rs:1129-1187](../../../../crates/bot_core/src/quoting/engine.rs)
- Fair-value options:
  - microprice of the Binance touch (size-weighted);
  - Cont-Kukanov-Stoikov best-level OFI summed over 1 s, normalised by a 60 s mean touch depth sampled at 250 ms, shift = clamp(α·clip(OFI/depth)), default α = 0 — [crates/bot_core/src/quoting/fair_value.rs:1-18, 79-88, 110-199](../../../../crates/bot_core/src/quoting/fair_value.rs)
  - lead-venue centre = binance_mid × (1 + EWMA basis), half-life 30 s, plus a lead-move side pull — [crates/bot_core/src/quoting/lead.rs:1-16, 88-120](../../../../crates/bot_core/src/quoting/lead.rs)
- Toxicity layer: score = 0.5·markout-EWMA + 0.3·VPIN + 0.2·large-print tail; factor = 1 + (max_factor-1)·score; extra widening of the hit side when OFI and momentum agree — [crates/bot_core/src/quoting/toxicity.rs:1-25](../../../../crates/bot_core/src/quoting/toxicity.rs)
- Config defaults:
  - cycle 500 ms, base_spread_bps 10, max_skew_bps 25, quote_notional_pct 0.05 ($500/side on $10k), requote_threshold_bps 1, max_quote_life_ms 30000, touch_margin_ticks 1, fair_value mid, ofi_alpha 0 — [config/config.yaml:85-137](../../../../config/config.yaml)
  - all experimental knobs off (event_driven, lead_fair_value, lead_pull, toxicity, inventory_age, venue offsets 0) — [config/config.yaml:104-173](../../../../config/config.yaml)
  - regime multipliers ranging 1.0/1.0, trending 1.5/0.7, chaotic 2.5/0.4 — [config/config.yaml:80-83](../../../../config/config.yaml)
  - risk: capital $10k, max_position 50 %, daily loss 3 %, collar 50 bps — [config/config.yaml:177-203](../../../../config/config.yaml)
- `risk_aversion_gamma: 0.1` exists in config — [config/config.yaml:174-175](../../../../config/config.yaml); [crates/bot_core/src/config.rs:119](../../../../crates/bot_core/src/config.rs). It has no reader in the quoting code: grep finds it only in config.rs and its tests, and `QuotingConfigValues` omits it — [engine.rs:82-102](../../../../crates/bot_core/src/quoting/engine.rs)
- Reusable volatility estimate: `RealizedVolTracker` (annualised std of log returns over `vol_window_size` = 120 samples, with `vol_sample_interval_secs` = 1.0 used for annualisation) — [crates/shared_core/src/math/stats.rs:31-77](../../../../crates/shared_core/src/math/stats.rs); [config/config.yaml:55-58](../../../../config/config.yaml). Its only consumer is the regime rule `realized_vol > 0.80 -> CHAOTIC` — [crates/bot_core/src/regime/rules.rs:69-84](../../../../crates/bot_core/src/regime/rules.rs)
- No fill-intensity (λ(δ) = A·e^{-kδ}) estimator exists in the code. PROPOSALS says k is to be "estimated per venue from F-13/F-02 data" — docs/PROPOSALS.md:102

### Inferences
- An AS/GLFT model (e.g. Hummingbot `avellaneda_market_making`, hftbacktest GLFT examples) would plug in at `venue_half_spread` + `inventory_skew_bps`/`skewed_quotes` inside `quote_venue_as` ([engine.rs:1018-1028](../../../../crates/bot_core/src/quoting/engine.rs)), as a `quoting.model` switch. The existing touch clamp, collar, tick rounding and requote logic downstream can stay unchanged.
- σ cannot be reused as-is. `SignalEngine.on_orderbook` feeds `vol_accel.observe(mid)` on every book update from all three venues mixed (no venue filter, [crates/bot_core/src/signals/mod.rs:81-86](../../../../crates/bot_core/src/signals/mod.rs); fed from [crates/bot_core/src/main.rs:456-463](../../../../crates/bot_core/src/main.rs)). Yet it annualises as if samples were 1 s apart. The returns therefore mix cross-venue mid jumps with irregular spacing. An AS port needs a per-venue (or lead-venue), time-sampled σ, for example a 250 ms or 1 s mid grid like the markout `MidHistory`.
- Intensity fitting (Hummingbot `TradingIntensityIndicator`-style, or hftbacktest's level-hit counting) can be computed from the recorded `md_trades` + `md_book` (section 5) offline, or online from the trade tape already on the bus.
- Because placement cancels and reposts every requote, a queue model would immediately penalise the current requote style. `place_quote` would need "amend/keep if unchanged" behaviour (it partly exists via `repost_action`, [engine.rs:782-805](../../../../crates/bot_core/src/quoting/engine.rs)) before queue position can accumulate.

### Gaps
- No measured fill-probability-vs-distance curve exists anywhere in the repo docs.

## 3. Signals

### Takeaway
Five classic signals plus VPIN exist. They feed only the 3-state regime classifier (spread/size multipliers) and the optional toxicity layer. They never move price except through the separate, off-by-default fair-value OFI term.

### Cited Findings
- `SignalEngine` composes CumDelta, OFI, TradeMomentum, VolAcceleration, LargePrint; VPIN is separate — [crates/bot_core/src/signals/mod.rs:8-32](../../../../crates/bot_core/src/signals/mod.rs)
- CumDelta: Σ(signed trade size) over a 60 s rolling window stamped with local receive time — [crates/bot_core/src/signals/cumulative_delta.rs:1-40](../../../../crates/bot_core/src/signals/cumulative_delta.rs); [config/config.yaml:50](../../../../config/config.yaml)
- "OFI" in signals is a static depth imbalance, not CKS OFI: (Σbid_size − Σask_size)/total over the top 5 levels of the latest snapshot — [crates/bot_core/src/signals/order_flow_imbalance.rs:1-47](../../../../crates/bot_core/src/signals/order_flow_imbalance.rs). The true CKS OFI lives only in `quoting/fair_value.rs` (Binance best level) — [fair_value.rs:184-199](../../../../crates/bot_core/src/quoting/fair_value.rs)
- Trade momentum: (buys − sells)/N over the last 100 trades by count, not size — [crates/bot_core/src/signals/trade_momentum.rs:1-57](../../../../crates/bot_core/src/signals/trade_momentum.rs)
- Vol acceleration: difference between consecutive annualised realised-vol readings — [crates/bot_core/src/signals/vol_acceleration.rs:1-52](../../../../crates/bot_core/src/signals/vol_acceleration.rs)
- Large print: trade.size > 10 (base units); "tail" = more than 3 such prints in 60 s — [crates/bot_core/src/signals/large_print.rs:1-64](../../../../crates/bot_core/src/signals/large_print.rs); [config/config.yaml:60-62](../../../../config/config.yaml)
- VPIN: fixed-USD buckets ($50k), mean of the last 20 |buy−sell|/bucket — [crates/bot_core/src/signals/vpin.rs:1-60](../../../../crates/bot_core/src/signals/vpin.rs)
- Regime: CHAOTIC if realized_vol > 0.80, TRENDING if |momentum| > 0.70, else RANGING. A new regime needs 5 confirm ticks (CHAOTIC is immediate) — [crates/bot_core/src/regime/rules.rs:67-95](../../../../crates/bot_core/src/regime/rules.rs); [config/config.yaml:64-83](../../../../config/config.yaml)
- Microprice exists only as a fair-value mode — [fair_value.rs:74-88](../../../../crates/bot_core/src/quoting/fair_value.rs)
- Backtest caveat: with `--regime computed` on 4 Hz recorded books, the bot sits in CHAOTIC 18 % of the time vs 4 % live, because realised vol per sample is inflated — [research/s3_backtest/REPORT.md:24-28](../../../s3_backtest/REPORT.md)

### Inferences
- The signal set is comparable to Hummingbot's indicator layer, but no signal has a measured information coefficient (PROPOSALS T-07 is still open, docs/PROPOSALS.md:115). nautilus_trader-style indicator objects would be a refactor, not a capability gain. The gap is evaluation, not computation.

### Gaps
- No IC or decay study is in the repo, apart from the microprice research referenced in `research/s2_microprice/REPORT.md` (not read here).

## 4. Paper venue fill model, latency, fees

### Takeaway
Fills are optimistic. A resting order fills against any public trade on its venue whose price is at or through our price, up to the full trade size, as if we were first in the queue. There is no queue-ahead, no partial share of the level, and no market-impact or book-state check. Latency is a fixed per-venue sleep with no jitter and no feed latency. The fee is a flat maker bps per venue.

### Cited Findings
- Config note: "PaperVenueClient uses an optimistic fill assumption (no queue-position modeling) — we assume we are always at the front of the book at our quoted price" — [config/config.yaml:8-11](../../../../config/config.yaml)
- Matching (`process_trade`) [crates/shared_core/src/venues/paper.rs:316-417](../../../../crates/shared_core/src/venues/paper.rs):
  - aggressor Sell matches our bids with `trade.price <= order.price`; aggressor Buy matches our asks with `trade.price >= order.price` (equality counts, so touch fills are fine) — paper.rs:328-345;
  - candidates sorted by price-time priority among our own orders only — :351-354;
  - `fill_size = min(remaining_trade_size, order.remaining_size)` — :366;
  - fill price = our quoted price, not the print — :389-391;
  - fill timestamp = the trade's exchange timestamp — :395.
- A trade only fills orders on the venue it printed on — [paper.rs:253-257](../../../../crates/shared_core/src/venues/paper.rs)
- Post-only crossing check against the latest touch, kept by a background book subscriber; this is the only use of the book in the paper venue — [paper.rs:277-296, 444-458](../../../../crates/shared_core/src/venues/paper.rs)
- Latency model:
  - a new order sits in `Sent` state during `placement_ms`, then becomes `Ack`, and only `Ack`/`PartiallyFilled` orders are fillable — [paper.rs:475-514](../../../../crates/shared_core/src/venues/paper.rs); [crates/shared_core/src/types/order.rs:40-42](../../../../crates/shared_core/src/types/order.rs);
  - a cancel of an Ack'd order stays fillable for `cancel_ms` — [paper.rs:519-555](../../../../crates/shared_core/src/venues/paper.rs);
  - pre-ACK cancels are immediate — paper.rs:524-529;
  - defaults Binance 5/5, Coinbase 12/12, Kraken 20/20 ms — [config/config.yaml:210-216](../../../../config/config.yaml);
  - "No jitter is injected" — [paper.rs:111-116](../../../../crates/shared_core/src/venues/paper.rs).
- No market-data (feed) latency is modelled: the engine sees books at local receive time and the paper venue matches trades as they arrive on the same bus — [docs/ARCHITECTURE.md:180-181](../../../../docs/ARCHITECTURE.md)
- The router awaits `place_limit_order` / `cancel_all` inline in its single select loop. The simulated sleeps therefore serialise all venues' order commands through one task — [crates/bot_core/src/routing/router.rs:156-169, 255-312](../../../../crates/bot_core/src/routing/router.rs)
- Fees: `fee = fill_size × price × maker_fee_bps/1e4`. Binance 0.0, Coinbase 0.40, Kraken 1.60 bps. Only maker fees exist, since only post-only orders are supported ("PaperVenueClient only supports post_only orders in MVP") — [paper.rs:58-80, 380, 430-436](../../../../crates/shared_core/src/venues/paper.rs); [config/config.yaml:205-209](../../../../config/config.yaml)
- Fill side effects: no removal of liquidity from the public book, and our fills are excluded from the recorded tape (`is_our_fill`) — [docs/ARCHITECTURE.md:257](../../../../docs/ARCHITECTURE.md)
- Effect noted in research: Coinbase/Kraken carry only 3-5 % of fills "because paper fills happen only at the touch and their books are thin and slow" — [research/s3_backtest/E02_E03.md:19-21](../../../s3_backtest/E02_E03.md). The E02 result is suspect because "with optimistic touch fills the pulled quotes are credited fills the real queue would not have given" — [E02_E03.md:133-136](../../../s3_backtest/E02_E03.md)
- A dashboard-only queue proxy exists: visible volume at or better than our price, from the bot book plus quotes. It is not used in fills — [dashboard/components/panels/QueuePosition.tsx:2-6, 50-53](../../../../dashboard/components/panels/QueuePosition.tsx)

### Inferences
- Plug-in point for a queue model (hftbacktest `ProbQueueModel` / `RiskAdverseQueueModel`, or nautilus `FillModel` prob_fill_on_limit):
  - on Ack, snapshot the visible size at our price from this venue's book, which the client already subscribes to via `spawn_touch_tracker` (extend it to keep levels, not just best prices);
  - store `queue_ahead` in `RestingOrder` ([paper.rs:83-94](../../../../crates/shared_core/src/venues/paper.rs));
  - on each book update, shrink `queue_ahead` by the level-size decrease (prob-queue: by the f(front, back) share);
  - in `process_trade`, consume trade size at our price from `queue_ahead` first, and fill strictly-through trades.

  All of this is local to `paper.rs`. The `VenueClient` trait and engine do not change, so the optimistic and queue models can run side by side as PROPOSALS F-02 suggests.
- Latency injection would replace the constant sleeps with a sampled distribution (hftbacktest `IntpOrderLatency` uses recorded latencies), plus a feed-delay stage on the bus in the backtest feeder. The router should spawn per-venue tasks or pre-ack so one venue's latency does not block others.
- Fee tiers / taker fees: `FeeConfig` is a single maker bps. Hummingbot-style per-tier fees or rebates (negative maker fee) are trivial to add here, but taker orders (needed for a hedge) are rejected today.

### Gaps
- No calibration data for real queue depletion or real order latency exists in the repo. Paper latencies are config constants, and the Health page plots them as flat lines (docs/PROPOSALS.md:81).

## 5. Backtest replay, clock, recorded data

### Takeaway
The backtest is a "same-code-path" replay: the live engine, router + risk and paper venues run on a paused tokio runtime driven by recorded `md_book` (top-20, 4 Hz, change-only) and `md_trades` (full tape with exchange and receive timestamps). It is deterministic and fast (6 h in about 10 s). The 4 Hz top-20 sampling limits L2 queue modelling, since the depletion of our level between snapshots is not observable, though trades at our price are.

### Cited Findings
- Design: a loader thread streams chunks from a read-only DB session. Books are emitted at `md_book.ts`, trades at `recv_ts` with the exchange ts as the trade time. Paused current-thread runtime; every timer fires in simulated time; data gaps of more than 5 s pause trading — [crates/bot_core/src/bin/backtest.rs:1-33](../../../../crates/bot_core/src/bin/backtest.rs)
- Clock abstraction: `trait Clock`, `SystemClock` live, `TokioClock` maps a tokio Instant to UTC on a paused runtime — [crates/bot_core/src/clock.rs:1-59](../../../../crates/bot_core/src/clock.rs). Paper venues use a `PaperClock` fn and `tokio::time::sleep` for latency — [paper.rs:167-176, 233-238](../../../../crates/shared_core/src/venues/paper.rs)
- Data load: `SELECT ts, venue, bid_px, bid_sz, ask_px, ask_sz FROM md_book` and `SELECT ts, recv_ts, venue, price, size, side, trade_id FROM md_trades`, merged and sorted by arrival time — [backtest.rs:183-245](../../../../crates/bot_core/src/bin/backtest.rs). The feeder sleeps until each event's simulated time and broadcasts it on the same bus channels as live — [backtest.rs:540-571](../../../../crates/bot_core/src/bin/backtest.rs)
- Wiring: the same `build_quoting_engine`, `build_risk_manager`, `Router`, `PaperVenueClient`, and fill forwarder with FIFO P&L. The regime is replayed from the recorded `signals` table by default — [backtest.rs:573-604](../../../../crates/bot_core/src/bin/backtest.rs); [REPORT.md:8-28](../../../s3_backtest/REPORT.md)
- Markouts in the backtest use the same `MidHistory`/`due_markouts` as live (250 ms aggregated-mid samples, +1/5/30/60 s, 2 s max gap) — [backtest.rs:455-508](../../../../crates/bot_core/src/bin/backtest.rs); [crates/bot_core/src/markout/mod.rs:28-81](../../../../crates/bot_core/src/markout/mod.rs)
- Recording:
  - `md_book` = best-first arrays of `recorder.depth` (20) levels, one snapshot per venue every 250 ms only if changed; `md_trades` = every public trade with ts and recv_ts — [docs/ARCHITECTURE.md:257-259](../../../../docs/ARCHITECTURE.md); [crates/bot_core/src/persistence/recorder.rs:14-68](../../../../crates/bot_core/src/persistence/recorder.rs); [config/config.yaml:223-232](../../../../config/config.yaml)
  - recording since 2026-11-23, retention 30 days — docs/BOT_SUMMARY.md:14; [docs/ARCHITECTURE.md:259](../../../../docs/ARCHITECTURE.md)
  - rows are dropped, not retried, when the writer falls behind — [recorder.rs:5-13](../../../../crates/bot_core/src/persistence/recorder.rs)
- Live feeds are richer than the recording:
  - Binance keeps a full local book from diff-depth @100ms + REST snapshot and publishes the top 200 levels — [crates/bot_core/src/market_data/binance.rs:1-34](../../../../crates/bot_core/src/market_data/binance.rs);
  - Coinbase level2 snapshot + deltas — [crates/bot_core/src/market_data/coinbase.rs:1-15](../../../../crates/bot_core/src/market_data/coinbase.rs);
  - Kraken v2 book snapshot + deltas — [crates/bot_core/src/market_data/kraken.rs:1-10](../../../../crates/bot_core/src/market_data/kraken.rs).
- Parity: fills within +4-9 % of live. Net bps within ±0.3 on ETH; BTC single run -0.41, mean of 5 warmups -0.18. Path noise is about ±0.2 bps per 6 h run — [REPORT.md:34-59](../../../s3_backtest/REPORT.md)
- Known gaps:
  - 4 Hz book samples make the replay requote on books up to 250 ms older (edge +0.15..0.22, markout -0.09..-0.24 bps);
  - the replay starts flat;
  - not replayed: daily-loss kill publisher, reconciler, clock-drift monitor, persistence;
  - router staleness still reads the wall clock.

  Source: [REPORT.md:61-68](../../../s3_backtest/REPORT.md).
- Determinism fix: price-time priority in paper matching and fixed forwarder order — [REPORT.md:29-31](../../../s3_backtest/REPORT.md); [paper.rs:348-354](../../../../crates/shared_core/src/venues/paper.rs)

### Inferences
- L2 queue model feasibility: trade-driven depletion works fully, because every trade is recorded with price/size/side. Size-decrease depletion at our level is observable only at 250 ms resolution, and only within the top 20 levels. That is adequate for a prob-queue approximation (hftbacktest's models also run on snapshots/diffs), but not exact. Raising `recorder.snapshot_interval_ms` toward 50 ms (allowed range 50..=60000) or recording diffs would improve it. Binance's full-book diffs at 100 ms are already in memory live, but not recorded at full rate.
- Latency injection fits naturally: the feeder already schedules each event at `t.at`. Adding a per-venue feed delay (to books/trades before the engine) and a sampled order latency (in paper.rs sleeps) needs no architectural change, because all timers run on the paused tokio clock.
- The harness already gives what a parameter sweep needs (env-var variants, CSV outputs, multi-window × warmup averaging; see the E02/E03 sweep of 240 runs, [E02_E03.md:7-18](../../../s3_backtest/E02_E03.md)). Porting an Optuna-style or walk-forward driver around `run.sh` ([research/s3_backtest/run.sh:1-40](../../../s3_backtest/run.sh)) is low effort.

### Gaps
- No data on how often the top-20 recording truncates our level (Kraken/Coinbase thin books). No measurement of recorder drop counts in the docs read.

## 6. Markout, attribution, P&L

### Takeaway
Markout attribution is solid and mirrors what Hummingbot/nautilus do not provide out of the box. It covers edge vs mid at quote time, adverse = 5 s markout − edge, inventory residual and fees, summing exactly to net.

### Cited Findings
- `AggMid` = mean of fresh per-venue mids, with a 250 ms history. `OrderMids` stamps `mid_at_quote` per order. The job computes +1/5/30/60 s markouts into `fill_markouts` — [crates/bot_core/src/markout/mod.rs:1-40](../../../../crates/bot_core/src/markout/mod.rs)
- Attribution formulas: edge = s·(mid_at_quote − p)·q; adverse = markout_5s_usd − edge; inventory = residual; fees = −Σfee; exact sum — [crates/shared_core/src/math/attribution.rs:1-11](../../../../crates/shared_core/src/math/attribution.rs). `mid_at_quote` is carried on `PlaceOrderCmd` from the engine ([engine.rs:1072, 1151](../../../../crates/bot_core/src/quoting/engine.rs)) and registered by the router on ack ([router.rs:264-266](../../../../crates/bot_core/src/routing/router.rs))
- Position/P&L: FIFO tracker in `routing/fill_pnl.rs` stamps `fill.pnl` (backtest uses the same `FillPnlTracker`) — [backtest.rs:583-587](../../../../crates/bot_core/src/bin/backtest.rs)

### Inferences
- The markout series is the natural objective for any ported tuner. The 5 s adverse term is also a ready target for an online adverse-selection estimator (the toxicity layer already uses a markout EWMA).

### Gaps
- None material for this question.

## 7. Risk

### Takeaway
Risk is a strong pre-trade layer: position including resting same-side orders, daily loss, drawdown, kill switch, stale data, venue health, price collar, post-only cross check, per-order notional, open-order caps and order rate. It has no portfolio or hedge logic.

### Cited Findings
- Checks 1-6 (position, daily loss, drawdown, kill, stale, venue health) — [crates/bot_core/src/risk/limits.rs:1-11](../../../../crates/bot_core/src/risk/limits.rs)
- `check_order_with_book`:
  - adds open same-side size, collar, post-only touch, then order caps;
  - daily-loss / drawdown breaches trigger the kill switch;
  - cancels are never gated.

  Source: [crates/bot_core/src/risk/manager.rs:447-509](../../../../crates/bot_core/src/risk/manager.rs).
- Caps: max_order_notional 10 % of capital, 6 open orders per venue / 12 total, 45 orders per 10 s per venue — [config/config.yaml:193-203](../../../../config/config.yaml)

### Inferences
- Open-source risk modules (Hummingbot's `inventory_target`, nautilus RiskEngine) would add little beyond what exists. The missing piece is inventory control by action (hedging), not by limits.

### Gaps
- None.

## 8. Hedging, multi-level quoting, cross-venue logic

### Takeaway
There is no hedge execution and only one level per side per venue. Cross-venue logic is limited to the aggregated mid, the divergence pause, and the off-by-default lead-venue fair value and side pull. Inventory is one net position shared across venues and skewed identically everywhere.

### Cited Findings
- The only "hedge" in the code is a dashboard display ratio `hedge_ratio = -net/max` — [crates/dashboard_api/src/serializers.rs:191, 462, 476](../../../../crates/dashboard_api/src/serializers.rs); PROPOSALS confirms "HEDGE Δ ... is today only `-net/max` ..., not an action" — docs/PROPOSALS.md:108
- Single level: `RestingQuote { bid: Option<Decimal>, ask: Option<Decimal>, size }` per venue — [engine.rs:104-112](../../../../crates/bot_core/src/quoting/engine.rs); `Quote` has one bid/ask and size — [engine.rs:1087-1095](../../../../crates/bot_core/src/quoting/engine.rs)
- Paper venue accepts post-only only, so a taker hedge leg is impossible today — [paper.rs:430-436](../../../../crates/shared_core/src/venues/paper.rs)
- Cross-venue:
  - aggregated mid = mean of fresh venue mids — [engine.rs:951-962](../../../../crates/bot_core/src/quoting/engine.rs);
  - divergence pause vs nearest fresh peer — [engine.rs:525-562](../../../../crates/bot_core/src/quoting/engine.rs);
  - lead venue hard-coded as Binance — [engine.rs:49-50](../../../../crates/bot_core/src/quoting/engine.rs);
  - E03/E02 — [lead.rs:1-16](../../../../crates/bot_core/src/quoting/lead.rs).
- Skew uses the global `net_base` from the position channel for every venue — [engine.rs:847-849, 1019-1020](../../../../crates/bot_core/src/quoting/engine.rs)

### Inferences
- Hummingbot's `cross_exchange_market_making` (quote on the slow venue, hedge as taker on the fast one) maps directly onto the existing Binance-lead structure. It would require taker order support in `PaperVenueClient` (walk the book, add a taker fee) and a hedge task subscribing to `fill_tx`.
- Multi-level quoting (Hummingbot `order_levels`/`order_level_spread`) would change `RestingQuote`, `plan_requote` and `place_quote` to vectors. The risk layer already counts resting same-side size ([manager.rs:468](../../../../crates/bot_core/src/risk/manager.rs)), but the open-order cap of 6 per venue would need raising.

### Gaps
- None.

## 9. Gap list vs typical open-source MM frameworks (summary)

### Takeaway
Compared with hftbacktest, nautilus_trader and Hummingbot, the bot is missing a queue model, latency modelling, intensity and σ estimation for model quoting, multi-level and hedge execution, fee tiers and taker support, and a parameter optimiser. It already matches or exceeds them on risk checks, markout attribution and same-code-path replay.

### Cited Findings
- No queue-position model; we are first in the queue at our price — [config/config.yaml:8-11](../../../../config/config.yaml); [paper.rs:337-372](../../../../crates/shared_core/src/venues/paper.rs)
- No intensity (k, A) estimation; `risk_aversion_gamma` is unused; no AS/GLFT — docs/PROPOSALS.md:26, 102; docs/BOT_SUMMARY.md:43
- σ estimate exists but is mixed-venue and irregularly sampled — [signals/mod.rs:81-86](../../../../crates/bot_core/src/signals/mod.rs); [stats.rs:43-77](../../../../crates/shared_core/src/math/stats.rs)
- Single level per side — [engine.rs:104-112](../../../../crates/bot_core/src/quoting/engine.rs)
- No hedge — docs/PROPOSALS.md:108
- Latency: constant per-venue order latency only, no jitter, no feed latency, serialised in one router task — [paper.rs:111-116, 494, 543](../../../../crates/shared_core/src/venues/paper.rs); [router.rs:156-169](../../../../crates/bot_core/src/routing/router.rs)
- Fees: flat maker bps per venue, no tiers, rebates or taker — [paper.rs:58-80](../../../../crates/shared_core/src/venues/paper.rs)
- No order amend / queue-preserving requote: always cancel-all + repost — [engine.rs:1129-1160](../../../../crates/bot_core/src/quoting/engine.rs)
- Parameter tuning not done (S3-B04, F-14 open) — docs/BOT_SUMMARY.md:40; docs/PROPOSALS.md:109
- Recorded book is 4 Hz top-20, not full-rate diffs — [docs/ARCHITECTURE.md:258](../../../../docs/ARCHITECTURE.md); [REPORT.md:61-64](../../../s3_backtest/REPORT.md)
- Strengths: same-code-path deterministic replay on a simulated clock ([REPORT.md:8-32](../../../s3_backtest/REPORT.md)), exact markout attribution ([attribution.rs:1-11](../../../../crates/shared_core/src/math/attribution.rs)), and a pre-trade risk layer with order caps ([manager.rs:447-509](../../../../crates/bot_core/src/risk/manager.rs))

### Inferences
- Port order that fits the code:
  1. Queue model in `paper.rs` (local change, makes every later result honest).
  2. Latency distributions + feed delay in the backtest feeder.
  3. Per-venue σ on a fixed grid, plus an intensity fitter from `md_trades`/`md_book`.
  4. AS/GLFT behind a `quoting.model` switch at `engine.rs:1018-1028`.
  5. Sweep/walk-forward driver over `run.sh`.

  Multi-level quoting and a cross-exchange hedge are larger refactors (engine data structures plus taker support in paper).
- hftbacktest is the closest conceptual match for items 1-2 (its queue and latency models are pluggable traits, analogous to our `VenueClient` + `PaperClock`). Hummingbot is the closest for items 3-4 (its AS strategy and trading-intensity estimator). nautilus_trader matters mostly for architecture patterns: `FillModel`, `LatencyModel`, `FeeModel` as backtest venue config.

### Gaps
- This note does not verify open-source framework internals; that is covered by other research tracks.
