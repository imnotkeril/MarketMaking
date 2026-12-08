# Proposals - design, features, operations, path to live (after v0.2.0)

date: 2026-11-23 · status: for the owner to choose · no code changed by this document · merges the first draft (3f89d5f) with the rewrite (7903bfa); old ids (U-, F-, B-, O-) are kept, new ones continue the numbering. Ids of the first draft folded into larger items: F-04 -> F-14 (+F-15), F-06 -> T-01, F-08 -> O-08, F-11 -> O-06, U-02 -> U-13, U-04 -> U-10, O-04 -> SEC-1.

Grounding: `README.md`, `docs/SPEC.md`, `MM_BOT_V2.md` (original vision, "§"), `docs/ARCHITECTURE.md`, `docs/REVIEW.md` (round 2 + verification), `docs/review/{design,correctness,security,verify}-r2.md`, `docs/QA.md` (AC table), `docs/RELEASE.md` (G-1..G-9), `docs/ROLLOUT.md`, `docs/RUNBOOK.md`, `config/config.yaml`, `crates/bot_core/src/{quoting,risk,signals}/**`, `crates/shared_core/src/venues/paper.rs`, `dashboard/components/**`. Screens looked at: `docs/reference/ref-2-panels.jpg`, `docs/img/{live-eth,pnl,replay,health}.png` (1600x900, today), `docs/review/shots/{analytics-btc-1440,topbar-fixed-375-full,topbar-fixed-halted-sim-1440}.png`. No fresh screenshots were taken (the H-G1 set is from today).

Legend. Priority: **P1** must (blocks a trustworthy 14-day paper run, or the dashboard shows wrong numbers), **P2** should, **P3** nice. Effort (agent time incl. tests/review): **S** <= half a day, **M** 1-3 days, **L** > 3 days. "Done" marks items closed since the first draft.

Already closed since the first draft: D-01 TopBar clipping, D-02 modal focus, D-05 waterfall sign (H-F9, 43b046d); Rust toolchain pinned to 1.96.0 (a74a8b7, half of O-01); gitleaks pre-commit hook + MIT licence (8040da1, part of O-03). v0.2.0 released (main a8871f2, tag + GitHub release); `ci.yml` ran green on PR #1 (rust clippy+test without a DB service, dashboard tsc/lint/build), so O-09 shrinks to adding gitleaks / cargo audit / npm audit jobs.

---

## 1. Summary - top 10

| # | id | P | Eff | Item | Why |
|---|---|---|---|---|---|
| 1 | B-05 | P1 | S | Write the FIFO realized P&L back onto each fill | `Fill.pnl` is always `None` (`shared_core/src/venues/paper.rs:365`); the realized delta is computed in `risk/manager.rs:273-274` and thrown away. Result: Analytics WIN RATE 0.0 %, PROFIT FACTOR 0.00, SHARPE 0.00, MAX FILL $0.00, empty spread-capture/win-rate/venue charts. This is a data bug, not an empty state |
| 2 | F-05 | P1 | M | Markout-based P&L attribution + markout panel | Today "spread capture" is measured against the mid at fill time; with touch fills the mid has already reached our price, so capture is ~0 and all loss lands in "adverse selection" (`docs/img/pnl.png`: gross spread -$0.03, adverse -$92.56 of -$96.54). We cannot tune what we cannot measure |
| 3 | F-01 | P1 | M | Outbound alerts (Telegram) + heartbeat | An unattended halt is silent (G-4, G10); the 14-day clock needs it |
| 4 | F-02 | P1 | L | Queue-aware paper fills with a side-by-side "optimistic vs realistic" P&L | Paper P&L is optimistic by construction (§2.6, ROLLOUT rule); the 14-day verdict and G11 depend on it |
| 5 | F-13 | P1 | M | Market-data recorder (trades + top-20 book) | No raw market data is persisted (migrations 001-012 have none), so no backtest, parity or tuning is possible; data takes calendar time to accumulate, start now |
| 6 | U-10 | P1 | M | Live page "Trading" first screen like ref-2 | At 1600x900 the print chart takes ~60 % of the screen, mostly empty after a restart; P&L, Inventory & Risk, Live Quotes and kill state are below the fold |
| 7 | B-01 | P1 | M | Order-path pack incl. R-26 order caps | Per-order notional, open-order cap, order-rate throttle and the R-09/R-24/R-25/R-29 fixes are G1/G5 items needed before any live stage and cheap now |
| 8 | O-06 | P2 | M | Prometheus metrics endpoint + 3 Grafana dashboards | Prometheus scrapes only itself (`config/prometheus.yml`), the bot has no `/metrics`, Grafana is empty; QA AC 5.6 "target UP" is NOT VERIFIED |
| 9 | T-01 | P2 | M | Avellaneda-Stoikov reservation price + vol/toxicity-adaptive spread | `quoting.risk_aversion_gamma` is configured (`config.yaml`, `config.rs:107`) but never read; spread reacts only to a 3-state regime multiplier |
| 10 | O-05 | P1 | S | `cargo update` for the 21 RustSec advisories, pin images, `cargo audit` in CI | Known-vulnerable rustls/quinn crates, floating `timescaledb:latest-pg16`, `prom/prometheus`, `grafana/grafana`, `rust:1-bookworm` (G-2, G-3) |

---

## 2. Design / UX of the terminal

### 2.0 Cross-cutting

| id | P | Eff | What (concrete) | Value | Deps | Backlog |
|---|---|---|---|---|---|---|
| U-01 | P1 | S | Empty and warm-up states: Print Chart / heatmap show "collecting 47 s / 180 s" until the window is filled (or backfill from F-13 data); KPI cards show "-" plus "needs >= 20 closed fills" below a minimum sample instead of red 0.0 % / 0.00; charts with no series use `EmptyState` with the reason | Stops fake numbers being read as results | B-05 (otherwise most Analytics cards stay empty for a real reason) | D-03, D-04 |
| U-03 | P2 | S | One formatter module (`lib/format.ts`): qty to lot precision (ETH 4 dp, BTC 6 dp), price to tick, USD 2 dp with `,` thousands, fees 4 dp, bps 1 dp; signed values always carry `+`/`-`; tabular numerals. Replace the ad-hoc `fmtNum` calls (TopBar "6447" vs P&L "5 001" vs book "1,713.70") | Consistency; trader reads numbers in one pattern | - | D-06, D-16 |
| U-05 | P2 | S | a11y pack: `aria-current="page"` in `NavBar.tsx`, a global `:focus-visible` ring, muted text lifted to >= 4.5:1 (Lighthouse `color-contrast` fails on /login too), `prefers-reduced-motion` disables `StatusDot` pulse and chart animation, `aria-live="polite"` on the alert log and `assertive` on the halt banner | AA basics; Lighthouse a11y 96 -> 100 on /login | - | D-13, A-03 |
| U-06 | P2 | S | Chart hygiene: TradingView attribution moved outside the plot (`TvSeriesChart.tsx`, `attributionLogo` off + footer text link), Cum. Delta "Current" figure small and right-aligned (no wrap), Health x-axis HH:mm:ss | Charts stop hiding data at the lower-left | - | D-08, D-09, D-14 |
| U-07 | P3 | S | Rename the green "LIVE" badge to "WS OK" (it reads as live trading next to PAPER); find the first-load 404 | Avoids a dangerous misreading | - | D-17, D-12 |
| U-08 | P1 | S | Halted-state pass. `topbar-fixed-halted-sim-1440.png` shows the status dot "RUNNING" in green next to "KILL SWITCH ON" and still offers PAUSE + KILL. Make it: red dot + "HALTED", a full-width red banner under the bar (reason, UTC time, trigger, "Clear kill" button), PAUSE/KILL disabled while killed, quoting panels greyed with "no quotes - halted", Live Quotes shows "-" not stale prices. Same for PAUSED (amber banner, "Resume" button). Verify with a real kill drill on ETH (RUNBOOK section 4), not only a simulation | The one state where the operator must act; today it is a small red label | - | D-15 |
| U-11 | P2 | S | Keyboard shortcuts with a `?` cheat-sheet: `1-8` pages, `[`/`]` switch pair, `Shift+P` opens Pause modal, `Shift+K` opens Kill modal (modal still asks for the PIN, so no one-key kill), `E` edit layout, `/` focus the Audit filter, `Esc` close | Faster operation; kill reachable without the mouse | U-08 | - |
| U-12 | P2 | M | Alerts UX: toast for WARN, sticky banner for CRITICAL, optional browser Notification + short sound for CRITICAL (off by default, toggle in the top bar), unread counter on a bell, "acknowledge" per alert, dedupe of repeating alerts ("StaleData Kraken x23 in 4 min") | Today alerts are only rows in a panel; the R-36 Kraken staleness floods them | F-01 for out-of-app delivery | D-15 |
| U-13 | P3 | M | Mobile "phone glance" route `/m`: status, Net PnL, position %, last 5 alerts, Pause/Kill/Clear kill (PIN), one sparkline. The full terminal stays desktop-first; < 768 px the Live grid becomes one column with full-width heatmap and a compact legend | Owner checks the bot from a phone; Live at 375 is a 50 px heatmap strip (`topbar-fixed-375-full.png`) | U-08 | D-07, D-11 |
| U-09 | P3 | S | Named layout presets per page and pair (the widget grid already has EDIT/RESET): "Trading", "Microstructure", "Debug"; stored in `layoutStore` | Reuse of the existing grid | U-10 | - |

### 2.1 Per page

**Live** (`app/page.tsx`, `docs/img/live-eth.png`)
- Works: the dark navy panels, salmon title tabs and mono data match ref-1/ref-2; print chart with own fills, bot bid/ask steps and vol band; tape with aggressor/ours/P&L columns; TopBar no longer clips (H-F9).
- Improve:
  - **U-10 (P1, M) first screen like ref-2**: row 1 = P&L tile (realized / unrealized / fees / net + equity sparkline) | Inventory & Risk (net, % of max, skew bps, exposure bar, daily-loss and drawdown usage, kill-switch tile) | Live Quotes (bid/mid/ask, spread bps, skew bps, quote age per side, POSTED / PULLED / STALE per venue). Row 2 = Print Chart (2 cols, 40 % height) + Orderbook aggregated. Row 3 = Fills feed, Alert log, Per-exchange stats. The heatmap moves to Microstructure or row 4. Keep the current grid as the "Debug" preset (U-09).
  - Print chart: default window 3m is fine, but after a restart show the U-01 warm-up label and backfill from F-13; cap the vol band to the drawn range; add a "quote distance to touch (bps)" readout next to BOT BID/ASK so the operator sees why fills are rare or frequent.
  - Indicators panel: "+ Indicators (4/23)" is good; add per-indicator tooltips with the formula (OFI, trade sign imbalance) and the window.

**Microstructure** (`app/microstructure`)
- Works: OFI, phase space, queue-position proxy (`QueuePosition.tsx`) already exist.
- Improve: add the §9 Page 3 views that matter for a market maker and are missing: **markout curve** (mean P&L per fill at +1 s/5 s/30 s/60 s, by venue and side; F-05), **cross-venue divergence** (Binance-Coinbase and Binance-Kraken mid in bps with a 5 bps alert band, §3.6), **lead-lag** (correlation of Binance mid change with Kraken/Coinbase mid change at lags 0-2 s; feeds T-04). Empty states per U-01.

**P&L** (`app/pnl`, `docs/img/pnl.png`)
- Works: waterfall sign fixed (H-F9), fee KPIs, cumulative fees line.
- Improve: (1) B-05 makes "realized" non-zero and fills the spread-capture histogram. (2) F-05 replaces the waterfall rows with **edge at quote time**, **markout loss (adverse selection) at 5 s**, **inventory P&L**, **fees** - all in USD and bps of traded notional, toggle as in §4.1 (USD / bps / % capital). (3) Fee-by-venue bars are empty while TOTAL FEES is +$1.72: compute from the fills history endpoint, not the in-memory window. (4) "FEES % GROSS" shows "-" when gross <= 0: show "n/a (gross <= 0)". (5) Daily performance table (§4.4) needs the F-03 daily rollup.

**Analytics** (`app/analytics`, `analytics-btc-1440.png`)
- Every KPI except fills and net is zero because of B-05. After B-05: define "win" for a market maker as **markout at 5 s > 0** (per fill), not FIFO-closing P&L, and say so in a tooltip; Sharpe on daily (or hourly) P&L, not per fill, with "needs >= 7 days" below sample (U-01); P&L by hour as bars of hourly net with fill count overlay.

**Replay** (`app/replay`, `docs/img/replay.png`)
- Works: playback controls, speed steps, signal readouts at the cursor.
- Improve: (1) D-10 bubbles: cap radius, log-size, legend, 40 % opacity, keep the line on top. (2) **U-14 (P2, L)** the §9 Page 5 promise: date + session picker, replay the print chart, book and own quotes/fills from F-13 data (today only cumulative delta from `signals`), and **incident markers** on the timeline from `alerts`, `kill_state` history and `order_events` (kills, pauses, regime changes, largest adverse fills by markout) with click-to-jump. This is also the operator's tool for the 14-day daily review.

**Audit** (`app/audit`, `AuditLog.tsx`)
- Works: type filter, CSV/JSON export.
- Improve: **U-15 (P2, M)** server-side audit: query `order_events` (CREATED/ACK/REJECT/CANCEL, ~790 k rows already), fills and alerts by time range, venue, severity, client order id; paginate; an order-lifecycle drawer (click a row -> all events of that client id with latency between them). Today the page shows only the session's alerts + fills from the browser stores (header comment says so). Format numbers (D-06).

**Config** (`app/config`, `ConfigView.tsx`)
- Works: live risk-usage card next to the YAML; derived USD/base limits.
- Improve: (1) D-11 horizontal scroll and values-first view (a table of the effective values with units, YAML collapsed). (2) **F-09 (P2, M)** editable whitelist (spread, skew, quote size, requote threshold, quote life; NOT capital or kill limits) behind the PIN, with validation by the same `config.rs` rules, a diff preview, an audit row and hot reload; every change is shown as a marker on P&L/Replay charts (needed to judge a change and because it restarts the 14-day clock).

**Health** (`app/health`, `docs/screenshots/archive/health.png`)
- Works: component grid, data-quality table with gaps (Coinbase 5, Kraken 12 per hour), resource usage.
- Improve: (1) **U-16 (P2, S)** "Venue latency history" plots the configured paper latencies (5/12/20 ms flat lines) - it measures nothing. Plot real feed lag (exchange event time -> receive time, p50/p99) and message rate per venue, plus clock offset (already measured, R-14). (2) Add Redis to the grid (§6.1 lists it, the screen does not). (3) Error-rate bars by type with a legend and hourly buckets; link a bar to the Audit page filtered to that type.

---

## 3. Trading features / strategy

Observation that drives this section: the vision's business goal is "adverse selection < 10 % of gross spread capture" (§1.2). The P&L screen (`docs/img/pnl.png`) shows adverse selection -$92.56 against a gross spread capture of -$0.03, so the goal is not even measurable yet. Part of that is the measurement (F-05), part is the strategy: quotes sit at mid +/- 5 bps x regime multiplier on all three venues, and a paper fill happens only when a trade prints at or through our price (`paper.rs:320-325`), so most fills arrive exactly when the price is moving through us. Measure first, then change the quoting, then freeze it before the 14-day clock starts.

### 3.1 Measurement and paper realism

| id | P | Eff | What (concrete) | Value | Deps | Backlog |
|---|---|---|---|---|---|---|
| B-05 | P1 | S | Router/fill forwarder sets `fill.pnl = Some(realized_delta)` from `PositionTracker::apply_fill` before persisting and broadcasting; backfill script recomputes `fills.pnl` FIFO per symbol for existing rows; restore keeps the real `mid_at_fill` instead of `fill.price` (`restore.rs:32`) | Analytics, P&L histograms, venue performance get real data | - | new |
| F-05 | P1 | M | Markouts: for every fill store `mid_at_quote` (mid when the order was decided, carried on the order) and compute markouts at +1 s, +5 s, +30 s, +60 s from the aggregated mid (background job writing `fill_markouts`). Attribution becomes: edge = (fill - mid_at_quote) x sign; adverse = markout_5s - edge; inventory = rest of mark-to-market; fees. Dashboard: markout curve, adverse share KPI vs the 10 % goal | Real adverse-selection number; the metric every later strategy change is judged by | B-05 | §1.2, §5.6 |
| F-02 | P1 | L | Queue-aware paper fills: on placement take the visible size at our price level from the venue book (latency-delayed per venue config) as `queue_ahead`; decrement it by trades at that price and pro-rata by size decreases at that level; fill only after `queue_ahead` is exhausted, partial by remaining trade size; a stricter "trade-through only" mode (price must trade strictly beyond us). Run the optimistic and the queue model in parallel as two shadow accounts on the same order stream and show both P&L lines | Turns the 14-day paper result into evidence (G6, G11 rule "paper results are not proof") | F-13 for validation | §2.6, G11 |
| F-13 | P1 | M | Market-data recorder: persist every trade and a top-20 book snapshot per venue every 250 ms (or diffs) to Timescale hypertables with compression after 1 day and retention 30 days (estimate a few GB/month per pair; measure before choosing); export to Parquet for research | Prerequisite for backtest, replay (U-14), warm-up backfill (U-01), parity (G11) | O-08 retention | G0, G11 |

### 3.2 Quoting

| id | P | Eff | What (concrete) | Value | Deps | Backlog |
|---|---|---|---|---|---|---|
| T-01 | P2 | M | Avellaneda-Stoikov model as `quoting.model: as` (keep `linear_skew` as default): reservation price r = fair - q x gamma x sigma^2 x tau, half-spread = gamma x sigma^2 x tau / 2 + (1/gamma) x ln(1 + gamma/k); sigma from the existing realized-vol signal, k (fill intensity decay) estimated per venue from F-13/F-02 data, tau a fixed horizon (e.g. 60 s) since crypto has no session end; clamp to [min_spread, max_spread]. Uses the dead `risk_aversion_gamma` knob or removes it | Spread and skew follow volatility and inventory risk instead of fixed bps | F-05 to judge it, F-14 to tune | F-06 |
| T-02 | P2 | M | Toxicity-adaptive spread: widen both sides by a factor from an EWMA of 5 s markouts (F-05), VPIN over volume buckets, and the large-print tail flag; widen asymmetrically on the side the flow runs into (|OFI| and trade momentum above a threshold widen the side being hit, or pull it for N ms) | Directly attacks the adverse-selection loss | F-05 | F-05 (old) |
| T-03 | P2 | S | Fair value = microprice (size-weighted touch) of the lead venue instead of the plain mid, plus an optional OFI alpha term (bps per unit OFI, fitted on F-13 data). Signals today only pick one of three regime multipliers (`regime/rules.rs`), they never move the price | Quotes centred where the next trade is likely, not where the last mid was | F-13 for fitting | - |
| T-04 | P2 | M | Lead-venue pricing: quote Coinbase and Kraken around Binance's fair value (Binance leads on ETH/USDT and BTC/USDT; confirm with the lead-lag view), pull a lagging venue's quotes when the lead moves > x bps until it catches up | Removes the stale-quote picks that a slower venue book causes | T-03 | - |
| T-05 | P3 | M | Multi-level quoting: N levels per side (config `levels`, `level_step_bps`, `size_decay`), inner level at the touch on the venue with the best fee, outer levels to absorb sweeps; the risk layer already counts resting same-side size (R-01) | More fills at better average edge in sweeps; needs F-02 to be honest | F-02, B-01 | - |
| T-06 | P3 | M | Per-venue economics: venue-specific spread offset = maker fee + measured adverse bps (Kraken maker 1.6 bps vs Binance 0.0 bps in `config.yaml`); auto-disable quoting on a venue whose 1-day markout-net P&L is negative (alert, not silent) | Stops quoting where it cannot pay | F-05 | - |
| F-07 | P3 | M | Cross-venue hedge leg in paper: when |net| > hedge threshold (e.g. 60 % of max) send a taker order on the most liquid venue, filled by walking the recorded book + taker fee + latency; "HEDGE Δ" in the top bar is today only `-net/max` (`serializers.rs:396`), not an action | Caps inventory risk without waiting for skew to work | F-02 (book walk), B-01 | F-07 |
| F-14 | P2 | L | Parameter tuning on recorded data: grid or Bayesian search over base spread, max skew, quote size, requote threshold, quote life, gamma; objective = markout-net P&L with a drawdown penalty; walk-forward folds + hold-out day; report fill rate, adverse share, Sharpe and the deflated Sharpe for the number of trials | Parameters chosen with evidence (G0), not by feel | F-15, F-13 | F-04 |

### 3.3 Signals

| id | P | Eff | What | Value | Deps | Backlog |
|---|---|---|---|---|---|---|
| T-07 | P3 | S | Signal evaluation report: information coefficient of OFI, cum delta, momentum, large-print tail vs next 1 s/5 s/30 s returns per venue (from F-13); drop or downweight signals with no edge; display in Microstructure | Evidence for T-02/T-03 instead of the regime heuristic | F-13 | QA 5.2 PARTIAL |
| T-08 | P3 | M | Regime model: once T-07 exists, either train the GMM (`--features ml`, needs pyo3 >= 0.24.1, S-10) or replace the 3-state rules with continuous inputs to T-01/T-02. Also test the `ml`-without-model fallback (QA 5.2 NOT VERIFIED) | Regime decisions with evidence | T-07 | S-10 |

### 3.4 Risk

| id | P | Eff | What | Value | Deps | Backlog |
|---|---|---|---|---|---|---|
| B-01 | P1 | M | Order-path pack: per-order max notional, max open orders per venue and total, order-rate throttle below venue limits (R-26); router ack/reject back to the engine so a rejected side is not shown as resting (R-09 / H-B23); respawned router drops pre-kill commands (R-24, mostly done in H-B22, verify); price on the venue's own touch with a tick of margin (R-25); reconciler compares venue open orders with tracked exposure and halts on mismatch (R-29) | Closes the remaining G1/G5 gaps; removes the 0.8 % stale rejects seen in soak | - | R-09, R-24..R-26, R-29, H-B23 |
| T-09 | P2 | S | Extra guards: inventory age limit (a position held > N min forces the reducing side to the touch), volatility circuit breaker (pause when 1-min realized vol or the large-print tail fires, auto-resume after calm), cross-venue divergence guard (pause a venue whose mid diverges > 10 bps from the lead), `max_drawdown_pct > 0` validation and skew clamp (R-19), flip-past-limit fix (R-31) | Fewer losses in the regimes that hurt a market maker | - | R-19, R-31 |
| B-04 | before live | M | UNKNOWN order outcome state (R-30, G4), live venue log redaction (S-06), clock threshold for signed requests (R-34) | Live gates | - | R-30, S-06, R-34 |

### 3.5 Pairs and backtest

| id | P | Eff | What | Value | Deps | Backlog |
|---|---|---|---|---|---|---|
| F-15 | P2 | L | Backtest/replay engine with the same code path: a `SimClock` + recorded-data `MarketDataSource` drive the unchanged `QuotingEngine`, `RiskManager`, `Router` and `PaperVenueClient` (F-02 fill model) in accelerated time; output fills, P&L, markouts in the same tables under a `run_id`. Parity test: replay a recorded paper day and compare with the live paper fills of that day (fill count, P&L, quote prices within tolerance) | G0 evidence and the G11 parity report; also powers F-14 | F-13, F-02 | G0, G11 |
| F-10 | P3 | M | Config-driven multi-pair: `pairs:` list in config generating one bot service per pair (keep process-per-pair: one pair's kill never touches another), a portfolio-level daily loss limit across bots, and an overview page (status, Net PnL, position %, last alert per pair). Owner deferred multi-pair: do after the 14-day run | Scale beyond ETH/BTC without copy-paste compose blocks | F-01 (alerts per pair) | F-10 |

---

## 4. Operations / reliability

| id | P | Eff | What (concrete) | Value | Deps | Backlog |
|---|---|---|---|---|---|---|
| F-01 | P1 | M | Notifications module: Telegram bot (token and chat id in `.env`, never logged); CRITICAL immediately (kill, halt reason, resume failure, all venues down, clock drift, reconcile mismatch), WARN as a 15-min digest with dedupe; `/status` reply (mode, Net PnL, position %, last alert); end-to-end test with a mock Telegram server plus one manual drill on paper. Email as a fallback channel optional | G-4, G10 "alert routes tested end to end"; required before Stage 2 | - | G-4, G10 |
| O-07 | P1 | S | Heartbeat / dead-man switch: the bot sends a heartbeat every 60 s to an external monitor (e.g. healthchecks-style URL chosen by the owner) or the Telegram module sends "no heartbeat from ETH bot for 3 min" from a separate watchdog container; Docker `healthcheck` on both bots using `/api/health` with `restart: unless-stopped` | A crashed process or a dead host is noticed; a kill alert cannot fire if the process is gone | F-01 | §8.3 |
| F-03 | P2 | M | Daily session report (UTC day): fills, edge, markout loss, inventory P&L, fees, net, max position, halts, uptime, venue stats; stored in `daily_pnl` (table exists, migration 004), shown as the §4.4 table and sent to Telegram | Makes the 14-day clock reviewable day by day | F-05, F-01 | F-03 |
| O-08 | P1 | S | Data lifecycle: Timescale compression (after 1 day) and retention policies (`order_events` 14-30 days, `signals` 30 days, `alerts` 90 days, fills kept); skip zero-order CANCEL rows (R-32: ~2 rows/s per venue while paused); scheduled `pg_dump -Fc` daily, keep 7, plus a monthly scripted restore drill (A-02 procedure, now in RUNBOOK) | `order_events` reached ~790 k rows in about two days; disk fills silently; G-5 | - | G-5, R-32 |
| O-05 | P1 | S | `cargo update` pass for the semver-compatible fixes (quinn-proto, quinn-udp, rustls, rustls-webpki, url, webpki-roots, tokio, anyhow, event-listener, crossbeam-epoch), `cargo tree -i` for pyo3/rsa/rkyv/libsqlite3-sys (likely optional sqlx drivers: disable features), re-test; `cargo audit` + `cargo deny` (licences too) in CI | 21 known advisories; Rust licence scan missing | - | G-2, A-01 |
| O-01 | P1 | S | Finish pinning: image tags by version and digest (`timescale/timescaledb:2.x.y-pg16`, `prom/prometheus:vX`, `grafana/grafana:X`, `rust:1.96.0-bookworm`, `node:20.x-alpine`); fix the 2 clippy lints of newer stable so an upgrade is one line | Reproducible builds; the floating builder already fails `-D warnings` | - | G-3 |
| O-09 | P2 | S | CI security jobs: gitleaks, cargo audit, npm audit (fail on high). Base CI (cargo clippy/test, dashboard tsc/lint/build) already green on PR #1 | Regressions caught without a local run | O-05, O-01 | G-6, G9 |
| O-06 | P2 | M | Observability: `/metrics` on each bot (quote cycle p50/p99, order place/cancel latency, rejects by reason, fills, feed lag and message rate per venue, kill/pause state, DB writer queue depth); Prometheus scrape targets `bot:8080`, `bot-btc:8080`; three provisioned Grafana dashboards (Trading, Venues, System); Alertmanager optional, Telegram stays the primary route | Closes QA 5.6 and 5.7 NOT VERIFIED rows (cycle p99, signal p99, refresh lag) with numbers | - | §16.1, QA 5.6/5.7 |
| O-10 | P2 | S | Log retention: compose `logging: json-file, max-size 20m, max-file 5` on every service; structured JSON logs from the bots; a short "where to look" table in RUNBOOK | Disk safety; incident evidence kept for days, not forever | - | G-6 |
| O-03 | P2 | S | Non-root containers (`USER` in `Dockerfile.bot` and `dashboard/Dockerfile`), read-only root fs where possible, resource limits; gitleaks job in CI (hook exists) | Host hardening for any non-local run | - | G-6 |
| B-02 | P2 | S | Test debt: control endpoint tests (R-27), uncovered guards M17 etc. (R-28), one persist-retry helper (R-40), condition-based supervisor tests (R-41); measure coverage once with `cargo llvm-cov` (QA 5.7 NOT VERIFIED) | Keeps the kill path honest as features land | - | R-27, R-28, R-40, R-41 |
| B-03 | P3 | S | Small fixes: bounded paper client-id set (R-33), per-venue / heartbeat-based staleness for quiet Kraken books (R-36), orphan CREATED without REJECT (R-35), GENERIC kill races (R-16, R-38, R-39) | Fewer false pauses and log noise | - | R-16, R-33, R-35, R-36, R-38, R-39 |
| O-02 | P2 | M | Next.js 14 -> 15 upgrade, `npm audit` clean, add CSP / `frame-ancestors` headers at the same time | 5 npm advisories incl. 1 critical | - | G-1, S-08, S-09 |

---

## 5. Security hardening backlog (brief)

| id | P | Eff | Item | Backlog |
|---|---|---|---|---|
| SEC-1 | P1 (owner, 5 min) | S | Rotate the dashboard password and control PIN, drop `MM_DEV_INSECURE=1` from the local `.env` (RUNBOOK section 7); boot then enforces strong secrets (H-S1) | R-37, G-7 |
| SEC-2 | P2 | S | Login rate limit and argon2 off the trading runtime: per-IP token bucket on `/api/login`, `spawn_blocking` for argon2 with a semaphore of 1-2 | S-03 |
| SEC-3 | P2 | M | Live-mode gate: `execution.mode: live` alone must not arm trading; require the `live` build feature AND a separate env `MM_LIVE_ARMED=<date>` AND a PIN-confirmed "arm live" control action logged to the audit table; config file mounted read-only | S-05 |
| SEC-4 | before live | S | Redact signed URLs and keys from `reqwest::Error` before logging in live clients (S-06); redacting `Debug` for `SecretsConfig`, `LiveApiKeys`, `AppConfig` (S-07) | S-06, S-07 |
| SEC-5 | P2 | M | Next.js upgrade (O-02); JWT out of `localStorage` into an httpOnly SameSite=strict cookie, WS auth by a short-lived ticket instead of `?token=`; CSP + `frame-ancestors 'none'` | S-08, S-09 |
| SEC-6 | P3 | S | pyo3 >= 0.24.1 (or drop it) if `--features ml` is ever built | S-10 |

---

## 6. Path to live (staged plan)

Nothing here is started by an agent. Every stage entry and every limit change needs the owner's explicit yes, quoted in `docs/ROLLOUT.md`.

| Stage | Goal | What must be true to leave it | Items |
|---|---|---|---|
| A. Measure (now, ~1 week) | Know the real edge | B-05 and F-05 live; F-13 recording both pairs; markout dashboard; alerts and heartbeat (F-01, O-07); O-08 retention + backups | B-05, F-05, F-13, F-01, O-07, O-08 |
| B. Model (~2 weeks) | Paper that predicts live | F-02 queue model with both P&L lines; F-15 backtest engine on recorded days; parity test of a recorded paper day passes within tolerance | F-02, F-15 |
| C. Strategy evidence (G0) | A strategy worth running | F-14 tuning with walk-forward + hold-out, net of fees, deflated Sharpe, capacity vs intended size; T-01..T-03 only if they beat the baseline; `quant` verdict written into SPEC; owner yes | F-14, T-01..T-03, T-07 |
| D. Frozen paper soak (G6, >= 14 days) | Stable behaviour across regimes | Strategy and limits frozen (any change restarts the clock); owner signs the limits table; daily report (F-03) every day; 0 unexplained halts; realistic (queue) P&L within the backtest band; R-09 resolved (B-01) | F-03, B-01, U-08 |
| E. Pre-live hardening | Safe to touch a venue | G4 unknown outcomes (R-30, B-04) with fault injection for timeout-after-accept/reject; G7 rate limits from headers, 429/418/403 handling, backoff with jitter, mocked tests; SEC-3 live arming; SEC-4 redaction; O-01/O-03/O-05/O-09 done; clock sync within 1 s (R-34, NTP on the host); secrets rotated; Next 15 | B-04, SEC-1..SEC-5, O-01, O-03, O-05, O-09 |
| F. Testnet | Prove the live clients | Binance spot testnet (and Coinbase sandbox if usable; Kraken has no spot testnet, so it stays paper) for >= 3 days: order lifecycle, cancel-all, kill drill, reconnect storms, reconcile vs venue; testnet keys separate from live; owner creates the keys | live clients, F-01 |
| G. Stage 2 live, minimal | Real fills, tiny size | One venue (Binance), one pair, capital a trivial amount set by the owner, trade-only keys with no withdrawal and an IP allowlist, supervised hours only, daily parity report live vs paper vs backtest (G11) | owner yes |
| H. Stage 3 | Gradual increase | One limit change at a time, each with the owner's yes and a written reason; roll back one stage on any unexplained discrepancy | owner yes |

---

## 7. Suggested next sprint (in order)

1. **B-05** per-fill realized P&L + backfill (S) - fixes the empty Analytics and P&L charts today.
2. **F-05** markouts and markout-based attribution (M) - the metric for everything that follows.
3. **F-13** market-data recorder with compression/retention (M) - data needs calendar time; start it early.
4. **O-08 + O-05 + O-01** retention and daily backup, `cargo update` for the advisories, pinned images (S each).
5. **F-01 + O-07** Telegram alerts with dedupe and heartbeat (M).
6. **U-08 + U-01** halted-state UX verified with a real paper kill drill, empty and warm-up states (S each).
7. **U-10** Live first screen like ref-2 (M).
8. **B-01** order-path pack incl. R-26 caps (M).

Owner-only items alongside the sprint: SEC-1 (rotate PIN/password, drop `MM_DEV_INSECURE`), the R-09 waiver decision (moot once B-01 lands), and do NOT start the 14-day paper clock until stage C freezes the strategy.

## Not proposed (on purpose)
- Live trading, exchange keys, withdrawals: blocked by design until gates G0-G11 and the owner's explicit yes.
- ML regime model before T-07 shows that the signals carry edge.
- Vault / multi-user auth / RBAC: single-operator local tool; revisit only if the dashboard is exposed beyond loopback.
