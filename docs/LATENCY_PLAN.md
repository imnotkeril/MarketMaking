# Latency plan: from hundreds of ms to single-digit ms on Binance

Status: ACCEPTED into `docs/plan.md` (2026-12-12). Tasks, order and checks live there; this file keeps the reasons and numbers.
Mapping: Stage 0 = LAT-01..05 (L0-2 is in F3-31) · Stage 1 = F3 Slice G (F3-28..31), except the real order client L1-4 / L1-5 / L1-7 =
LAT-06, after F3, because F3 allows no live code · Stage 2 = LAT-07, 08 · Stage 3 = LAT-09.
Code base studied at `aff9dff`.
Scope: Binance only. Coinbase and Kraken stay as signals (about 190 / 250 ms round trip from Japan).
Paper only: nothing here enables live trading. Steps that need keys, money or a live order are marked **OWNER YES**.

## 1. Where we are

### Measured from the owner's PC (2026-12-12)

| What | p50 | p90 | p99 | Source |
|---|---|---|---|---|
| Spot WebSocket API round trip (`ping`, n=200) | 4.1 ms | 5.8 | 13.8 | one open connection |
| USD-M WebSocket API round trip (n=200) | 3.3 ms | 4.9 | 12.1 | one open connection |
| Spot REST round trip, reused connection | ~10 ms | | | curl, a few samples |
| `bookTicker` arrives before `depth@100ms`, BTC (n=5,776) | 52 ms | 93 | 100 | same update id on both streams |
| Same, ETH (n=2,687) | 54 ms | 92 | 99 | same |
| Database disk flush (`fdatasync`) | ~5 ms mean | | | `pg_test_fsync`, container `/tmp` |

`ping` does not reach the matching engine. Real order-to-ack time is unknown until a keyed test.
The PC clock is about 1.7 s behind Binance, so one-way times cannot be measured yet.

### Our own code: baseline of the hot path (LAT-03, 2026-12-13)

`cargo bench -p bot_core --bench hot_path` (add `-- <filter>` for one case). Microseconds per call: median of five runs, then
(lowest-highest run). Each run times 100,000 single calls per case. These are the numbers F3-28..31 and LAT-09 compare with.

| Case | What is timed | p50 us | p90 us | p99 us |
|---|---|---|---|---|
| `control/clock` | cost of the timer itself, included in every row | 0.02 (0.02-0.02) | 0.03 (0.02-0.03) | 0.03 (0.03-0.03) |
| `parse/spot_trade` | `@trade` text -> `Trade` | 0.80 (0.79-1.50) | 1.35 (0.83-1.68) | 1.68 (1.66-2.31) |
| `parse/spot_depth_20` | depth diff, 20 levels per side, current spot feed (JSON value, then struct) | 5.53 (5.40-7.78) | 9.26 (8.78-9.75) | 21.2 (15.7-30.4) |
| `parse/spot_depth_100` | same, 100 levels per side | 24.3 (24.0-24.7) | 38.2 (37.6-40.1) | 55.6 (52.6-65.7) |
| `parse/platform_depth_20` | `binance_depth::parse_diff` (one step, prices to decimals included) | 2.96 (2.89-4.82) | 5.58 (4.07-5.73) | 6.44 (5.95-20.5) |
| `parse/platform_depth_100` | same, 100 levels per side | 12.5 (12.3-19.7) | 21.8 (21.5-23.9) | 35.7 (29.0-46.9) |
| `book/apply_20` | diff into the 1000-level book, prices to decimals included | 3.38 (3.34-3.44) | 5.86 (5.08-6.38) | 7.32 (6.86-10.1) |
| `book/apply_100` | same, 100 levels per side | 19.4 (19.1-35.5) | 34.0 (30.8-40.7) | 55.6 (42.5-84.7) |
| `book/publish_200` | 200 levels per side built for the bus | 0.81 (0.79-1.39) | 0.84 (0.80-1.55) | 1.53 (1.47-1.81) |
| `book/clone_200` | copy of that book, paid by each subscriber | 0.15 (0.14-0.23) | 0.16 (0.15-0.26) | 0.25 (0.23-0.38) |
| `quote/event_hold` | `on_orderbook` + `on_book_event`, quotes stay | 1.26 (1.25-1.29) | 2.19 (1.86-2.44) | 2.75 (2.62-3.23) |
| `quote/event_requote` | same, cancel + bid + ask | 1.83 (1.80-2.71) | 3.10 (2.67-3.33) | 3.92 (3.43-15.2) |
| `quote/cycle_requote_3_venues` | `on_orderbook` + `on_cycle`, all three venues replaced | 5.10 (5.03-5.26) | 8.43 (5.18-9.01) | 10.4 (10.1-24.5) |
| `risk/check_place` | `check_order_with_book`, accepted Place | 0.47 (0.46-0.62) | 0.71 (0.47-0.77) | 0.86 (0.72-1.11) |
| `total/depth_100_to_2_orders` | depth text -> parse, apply, publish, 1 copy, decision, 2 risk checks | 58.7 (58.3-65.7) | 105.8 (93.5-117.0) | 150.9 (139.7-231.8) |

Conditions: Ryzen 7 5800X, Docker `rust:1-bookworm` on Windows (WSL2), rustc 1.96.0, default bench profile (no LTO), no CPU pinning.
**The PC was not quiet**: load average 15-23 during run 1, falling to about 5 in runs 3-5, with the bots and the recorder running.
- **Usable now:** p50. Over the last four runs it stays within 4 % for most cases; `parse/*_depth_20` (44 % and 67 %),
  `book/clone_200` (14 %) and `total` (13 %) move more, so repeat those.
- **Repeat on a quiet machine before comparing:** every p90 and p99. They include other processes taking the core, so a
  change smaller than about 2x at p99 cannot be judged from this table.

What it says:
- Parsing and applying a large diff is most of the total; decision plus two risk checks is about 3 us of about 59.
- The one-step platform parser takes about half the time of the spot feed's two-step one, and its output already holds decimals.
- All of it is about 0.06 ms at p50, against 0-500 ms of timer (B1) and 0-100 ms of batching (B2). Software speed matters after those.

Limits: synthetic frames (ETH-like, every 0.01 tick filled, 20 and 100 changed levels per side; real diff sizes were not measured).
Settings are `config/config.yaml`, with the event path switched on. Not covered: socket and TLS, task wake-ups and channels, the order insert
(B3), sending. The parts add up to about 47 us, not 59: single cases probably run with warmer caches (not checked). The spot parser and book are private
in `market_data/binance.rs`; the bench runs a copy and stops if the original changes.

### What slows one requote today

| # | Where | Cost | Evidence |
|---|---|---|---|
| B1 | Quoting runs on a 500 ms timer | 0-500 ms, mean 250 | `quoting/engine.rs` `run`, `cycle_interval_ms` |
| B2 | Book comes in 100 ms batches | 0-100 ms, median 52 | `market_data/binance.rs:134` |
| B3 | Each Place waits for a database insert with a disk flush | ~5 ms x 2 sides, up to 500 ms timeout | `router.rs` `begin_place` -> `emit_created`, `synchronous_commit = on` |
| B4 | Live client is not pipelined: cancel, bid, ask go one after another | 3 round trips | `pipelined()` is true only in `venues/paper.rs:817` |
| B5 | Live orders go over REST | ~10 ms instead of ~4 per call | `venues/live/binance.rs` |
| B6 | Every book update builds 200 levels per side and is cloned for each subscriber; JSON is parsed twice | not measured | `LocalBook::to_orderbook`, `CombinedEnvelope` |
| B7 | No release tuning, no benchmarks, no tick-to-order metric | unknown | root `Cargo.toml`, no `benches/` |

Estimated tick-to-ack today if it were live from home: **about 340 ms on average, 600+ ms worst case**. B1 and B2 are about 90 % of it.

### Defects found on the way
- **D1: the live client cannot receive fills.** It opens the user stream with `POST /api/v3/userDataStream`, which now answers
  `410 Gone` (checked without a key). The replacement is `userDataStream.subscribe.signature` on the WebSocket API. Paper is not affected.
- **D2: `paper.latency` in `config.yaml` assumes an EU host** (Binance 80 ms one way). From Japan it is a few ms; Coinbase and Kraken are
  about 95 / 125 ms, not 50 / 60.

### Hard limits speed does not remove
- Spot: 100 new orders per 10 s and 200,000 per day (`exchangeInfo`). Per day that averages 23 orders per 10 s, about **one two-sided
  requote per second**. USD-M: 300 per 10 s, 1,200 per minute.
- BTC `bookTicker` sends ~98 updates per second, so the bot must choose which moves deserve an order.
- Our own cap is 45 orders per 10 s (`risk.max_orders_per_window`).

### Will speed make money? Not shown so far
S3-E01 (event-driven requote) gave -0.00 bps on ETH and +0.02 on BTC against a 0.3 bps bar. That test still used 100 ms batches and
min 100 ms pacing, so it does not settle the single-digit ms case, but it is a warning. The honest backtest loses about 15 bps per fill, with
a 7.5 bps maker fee on Binance. Current recordings cannot answer it either: the book is stored every 250 ms. Hence gate G-A below.

## 2. Stage 0: measure first (shared by all stages)

| Task | What | Check |
|---|---|---|
| L0-1 | **OWNER**: sync the Windows clock; alert when the offset exceeds 50 ms | offset < 20 ms against Binance `serverTime` |
| L0-2 | Stamp every requote: exchange event, socket receive, decision, send, ack. Monotonic clock inside the process, histograms in Prometheus | Grafana shows p50 / p99 of each segment; the segments add up to the total |
| L0-3 | `criterion` benches: parse, book update, quote decision, risk check | numbers recorded here as the baseline |
| L0-4 | Record raw `bookTicker` and trades for BTC/ETH spot with receive time, at least 3 days | no gaps; disk use per day noted |
| L0-5 | Correct paper latencies for Japan (D2) as a named profile; keep the EU profile so parity hashes stay valid | `research/f3_parity/baseline.sh verify` still OK |

**Owner, 2026-12-12: G-A is not a kill switch.** Speed work stays in the plan whatever the result; a test covers only its own
conditions. G-A is now a map of where speed pays, rerun when conditions change (plan.md QUEUE, LAT-05). The text below is the old rule.

**Gate G-A (go / no-go).** Replay the L0-4 data at 250, 50, 10, 5 and 2 ms total latency. Plot net bps per fill and 5 s markout against latency.
Go on for profit only if 250 -> 10 ms improves net by more than 0.3 bps on both symbols. Otherwise Stage 1 is a learning project and
Stages 2-3 are not worth paying for.

## 3. Stage 1: fast software at home

Target: **tick-to-ack p50 8-15 ms, p99 under 40 ms** (estimate: feed ~2 + code < 1 + API ~4 + engine a few ms). Cost: $0.

| Task | What | Removes | Check |
|---|---|---|---|
| L1-1 | Add `bookTicker` as the source of the touch; `depth@100ms` stays for depth, heatmap and queue size. Order the two by update id so an old batch never overwrites a newer touch | B2 | recorded-stream test: touch never goes back in update id |
| L1-2 | Quote on events: react when the target moves by the threshold; the timer stays as fallback. Pacing from the order budget, not a fixed 100 ms. Cancels always allowed | B1 | no requote storm on reconnect; budget never exceeded |
| L1-3 | Replace the blocking insert: append CREATED to a local journal file before sending, write to the database in the background. Reconcile with the venue's open orders at start | B3 | kill -9 between send and ack: the order is found after restart; a full or unwritable journal blocks sending |
| L1-4 | Binance WebSocket API client: `session.logon` (Ed25519), `order.place`, `order.cancel`, `order.cancelReplace` by `orderId`, user stream by signature | B5, D1 | mock-server tests: reconnect, lost ack, duplicate, 429 |
| L1-5 | Pipelined sending for that client. A replace is one message per side and costs one order. It is **not atomic**: the cancel can succeed while the new order fails | B4 | all four result combinations tested; exposure counts both orders until confirmed |
| L1-6 | Same replace semantics in the paper venue, then A/B against the current bot for at least 6 h | | p50 / p99 per segment; net bps against the 0.3 bar |
| L1-7 | **OWNER YES**: Spot Testnet key for L1-4 / L1-5. Testnet proves correctness, not speed | | order lifecycle passes end to end |

Order: L1-1 -> L1-2; L1-3 in parallel; L1-4 -> L1-5 -> L1-6. About 1-2 weeks of agent work. L1-3, L1-4 and L1-5 are order-path code: opus plus review.

Risks: L1-3 changes guarantee G3 (a power cut can lose the last journal lines; start-up reconciliation covers it). Home internet or Windows
updates can cut the bot off while orders rest, so live trading from home is not recommended at any speed.

## 4. Stage 2: server in AWS Tokyo

Target: **tick-to-ack p50 4-10 ms, p99 under 20 ms**. The median improves by only ~3 ms over Stage 1, because home is already ~4 ms away.
The real gains are stable tails, uptime and a correct clock. Binance's own feed delay stays: a 2023 test inside AWS Tokyo saw p50 ~4 ms, p99 ~13 ms.

| Task | What | Check |
|---|---|---|
| L2-1 | **OWNER YES** (AWS account, billing alarm). Start a `t3.micro` in each Tokyo zone for an hour and run the same probe. Compare by zone id (`apne1-az1`...) | table of p50 / p99 per zone. Cost under $1 |
| L2-2 | Decide: rent only if p99 improves at least 2x over home | decision written here |
| L2-3 | Slim deployment: only the trading process and journal on the server. Database, Grafana and dashboard stay at home, fed asynchronously over a private tunnel | pulling the tunnel does not stop or slow trading |
| L2-4 | Hardening: no public ports, SSH keys only, chrony on the AWS time source, kill switch reachable without the dashboard | port scan clean; clock error < 1 ms |
| L2-5 | 72 h paper soak, home and server side by side | p50 / p99 comparison, no restarts |

Monthly price, on demand, x730 h, before disk, IP and traffic: `c8g.large` (ARM) $73, `c7i.large` $82, `c7i.xlarge` (4 vCPU) $164.
Start with `c7i.large`. About 3-5 days of work.

## 5. Stage 3: squeeze the rest

Target: **tick-to-ack p50 3-6 ms, our own code under 100 us p99**. Most of what remains belongs to Binance.
Do it only for the segment that L0-2 shows is the largest. Each item is kept only if it wins at p99.

| Task | What | Expected gain |
|---|---|---|
| L3-1 | Release profile: `lto = "fat"`, `codegen-units = 1`, `target-cpu` of the server | some us |
| L3-2 | Single-threaded hot path: feed -> decision -> risk -> send in one task on its own core, no broadcast clones; dashboard and recorder get copies outside it | tens of us, better tails |
| L3-3 | Prices as integer ticks, typed JSON parse without the intermediate value | tens of us |
| L3-4 | SBE market data (binary): `bestBidAsk` in real time, depth every 20 ms instead of 100. Needs an Ed25519 API key, no permissions. **OWNER YES** | less parsing, 5x fresher depth |
| L3-5 | FIX order entry against the WebSocket API, measured side by side. **OWNER YES**: needs a key with FIX permission | unknown, measure |
| L3-6 | Kernel settings: CPU isolation, busy polling | tails |

About 1-2 weeks. Not planned: FPGA, kernel bypass, paid private lines. Venue-side delay of milliseconds hides gains of microseconds.

## 6. Summary

| | Now (if live) | Stage 1 | Stage 2 | Stage 3 |
|---|---|---|---|---|
| Tick-to-ack p50 | ~340 ms | 8-15 ms | 4-10 ms | 3-6 ms |
| Cost per month | $0 | $0 | from ~$80 | from ~$80-165 |
| Work | - | 1-2 weeks | 3-5 days | 1-2 weeks |
| Needs from the owner | - | clock sync, testnet key | AWS account | API keys |

All stage figures are estimates until L0-2 and a keyed test replace them.
Recommendation: Stage 0, then gate G-A, then Stage 1. Decide on Stage 2 from the L2-1 probe. Stage 3 only on evidence.

## 7. Owner decisions
1. **Where to build.** DECIDED 2026-12-12: in the new platform runtime (F3 Slice G), not in the old `mm_bot`.
2. **Spot or USD-M futures.** Futures allow 3x more orders per 10 s and answered slightly faster. Fees must be checked first, and leverage and
   funding add risk. Default: spot.
3. **Account access.** Whether the owner's account may use Binance.com from Japan at all must be settled before any live step. Binance Japan is
   a separate venue and none of these measurements cover it.

## 8. Sources
- Binance spot API docs: `web-socket-api.md`, `sbe-market-data-streams.md`, `fix-api.md`, `faqs/order_count_decrement.md`
- Live `exchangeInfo`, spot and USD-M, 2026-12-12
- Feed latency in AWS Tokyo, June 2023: https://ember.deltixlab.com/docs/performance/ws-market-data/
- Zone selection method: https://github.com/ValtteriL/harjus/blob/main/docs/choose-optimal-az.md
- AWS price list, `ap-northeast-1`, published 2026-12-11
- Own results: `docs/BOT_SUMMARY.md`, `docs/STATE.md` (S3-E01, S3-F3), `research/s4_honest_paper/REPORT.md`
