# SIM-01 - how realistic is the replay fill model? (2026-12-22)

**Window defect in the numbers below (warm-up counted twice): see the note of 2026-12-23 at the end.**

**Answer: the negative verdicts survive.** Every fill-model choice we can defend moves the BIG-05 headline cells by
**-0.09 .. +0.27 bps** of gross, against the **+1.2 bps** that BIG-05 says is missing (MM-Q01 asks the same). The most
optimistic model this report calls credible (pro-rata queue, 50 ms to the venue, cross fills) gives Binance gross
**BTC -1.18, ETH -1.00 bps** at $10k (BIG-05: -1.23 / -1.27). Even the optimistic bound (front of every queue, 50 ms,
cross fills) stays at -1.18 / -1.01. The reason is structural, not a tuning detail: **74-100 % of `mm_pro`'s fill notional
comes from prints that trade *through* its price** (a sweep runs over the quote), so the queue model, which only decides
fills *at* our price, cannot change much, and latency 50 .. 250 ms changes gross by < 0.1 bps. Paper / recorded data only.

The one real gap found is a missing fill type (cross fills, below): a fix with tests is in the engine as an option, not
the default. It makes the result *better* by +0.10 .. +0.16 bps, not worse, so nothing negative rests on it.

What this report cannot say: **there is no real exchange fill anywhere in this project** (paper only, no keys). The live
"ground truth" is the same engine on the live feed; it checks the replay chain (recording, timing, feed cadence), not the
matching rules against a real venue. Queue position without L3 data is an estimate in every model here.

## 1. Assumptions of the model and their bias (code: `crates/bot_core/src/platform/exec/paper.rs`)

Used by `replay` and by `strategy-host` (live paper) alike. Bias = direction on gross bps if the assumption is wrong.

| # | assumption | where | bias of gross | measured here |
|---|---|---|---|---|
| 1 | A new limit order rests at the BACK of the displayed size at its price, read from the last book (Binance recording: 20 levels, one snapshot per ~250 ms) | `activate` | snapshot age: either way; FIFO itself is right | front vs base: -0.09 .. +0.04 |
| 2 | Cancels at our price are all behind us (`cancels_behind`, default); `pro_rata` optional | `on_book` | pessimistic on fills at our price | prorata vs base: -0.09 .. 0.00 |
| 3 | An order that creates its price level is first | `activate` | neutral (we were alone) | in all variants |
| 4 | A print at our price (aggressor on the other side) eats the queue ahead, then us; each print fills at most its own size over all our orders | `on_trade` | neutral | through_only vs base: -0.04 / -0.07 |
| 5 | A print through our price fills us at our price, capped by the print size | `on_trade` | neutral (the sweep would have hit us); these fills are the most adverse, but that is the market, not the model | 74-100 % of notional |
| 6 | **No fill when the recorded book crosses our resting price without a print** (the order that moved the other side onto our price would have traded with us) | was missing | fills undercounted; their markout is *better* than through fills here (-0.5 .. -0.8 vs -0.9 .. -1.3 bps at 5 s), so it was pessimistic | cross: +0.10 / +0.16, 25-38 % of notional |
| 7 | A book that already shows a trade can arrive before the print (prints by `recv_ts`, books by `ts`): the trade is counted as a cancel and again as a print | `on_book` + `on_trade` | optimistic (queue double counted) | bounded by `front` (queue 0): <= +0.04 |
| 8 | Levels deeper than the shown book: queue ahead 0 | `on_book` | optimistic | not reached: mm_pro quotes inside 20 levels |
| 9 | Order and cancel reach the venue after `order + market_data` latency (160 ms in BIG-03/05); fixed, no jitter, no rate-limit rejects, no outages; our own fills are known at once | `order_delay`, `advance` | optimistic (no p99 tail, no fill-report delay) | lat50/125/250: -0.07 .. +0.09 |
| 10 | Our orders are invisible to others; own impact only through the BIG-03 price penalty (prints law + resting term) | `apply_fill` | proxy, direction unknown | BIG-03: 0.03-0.3 bps on Binance |
| 11 | Hidden / iceberg size never seen: queue ahead may be larger in reality | `activate` | optimistic | not measurable (no L3) |
| 12 | Fees exactly the tier's maker rate; every fill maker; inventory marked at mid at the end | `FeeBook` | neutral | checked by BIG-02 `check.py` |
| 13 | Replay feed: Binance books every ~250 ms (recording cadence) while the live host gets the depth stream at its own rate | `source_md.rs` | quotes priced on staler books: pessimistic for replay | live vs replay below |

The old engine of `bot` / `bot-btc` (`shared_core::venues::PaperVenueClient`) has different rules (paper.rs module docs,
F3-17 table); it decides none of the verdicts named here and was not audited.

## 2. Ground truth: live paper vs replay of the same hours (`live.sh`, `live_cmp.py`)

`mm-eth` (strategy `mm`, the base engine of `mm_pro`, same paper engine, same latency) on `strategy-host`, read-only from
`tm_fills` / `tm_orders`, against `replay` of the same instance over the recording. Windows with both sides running and no
restart inside: W1 2026-12-21 04:10-06:30Z, W2 2026-12-22 03:00-04:55Z. Markouts against the same recorded Binance mid
on both sides. **BTC cannot be compared: `md_book` has no BTC/USDT row after 2026-12-16 09:34Z** (only prints), so its
replay has no book (0 fills). Replay orders include its 15 min warmup.

| ETH | W1 live | W1 replay | d | W2 live | W2 replay | d |
|---|---:|---:|---:|---:|---:|---:|
| orders/h (all venues) | 20,350 | 22,389 | +10 % | 19,392 | 22,302 | +15 % |
| Binance fills/h | 717 | 730 | +2 % | 829 | 1,071 | +29 % |
| Binance notional/h | $21,673 | $20,306 | -6 % | $18,642 | $27,344 | +47 % |
| Binance $/fill | $30.2 | $27.8 | -8 % | $22.5 | $25.5 | +14 % |
| Binance edge vs mid at fill, bps | +0.70 | +1.20 | +0.50 | +0.07 | +0.95 | +0.89 |
| Binance markout 1 s, bps | -0.86 | -1.06 | -0.21 | -1.09 | -1.05 | +0.04 |
| Binance markout 5 s, bps | -1.31 | -1.27 | +0.03 | -0.69 | -1.02 | -0.32 |

- Fill rate: W1 within a few %, W2 +29 % fills in replay. Two windows, one pair: not a gate, an indication.
- Fill price: replay edge at the fill is 0.5-0.9 bps higher, but the 5 s markout (what reaches gross) is the same or
  worse in replay (+0.03, -0.32). Part of the edge gap is time alignment (live fill times are host-clock times, the mid is
  the recorded 250 ms book). **No sign that replay is more optimistic than the live engine on what matters for gross.**

## 3. Sensitivity of the BIG-05 headline cells (`sens.sh`, `agg.py`)

Cell = the BIG-03/05 instance (mm_pro toxkeep, Binance spot, impact `full`, retail_bnb, $10k), 8 golden windows of 6 h,
one fill-model variant each. `base` reproduces BIG-05 exactly (fills, notional, fees and equity equal BIG-03's run
bit for bit; the stored digest differs only because MM-Q01 added mm_pro parameters after BIG-05). Latency L = decision ->
venue = `order_ms + market_data_ms`, split in halves (base: 80 + 80 = 160 ms). Markouts by `agg.py` (recorded Binance mid,
notional weighted; it reads ~0.2 bps less negative than the engine's own `markouts.csv`, same for every variant).

| variant | BTC gross bps (SE) | d | ETH gross bps (SE) | d | BTC / ETH fills/h | share of notional at / through / cross (ETH) |
|---|---:|---:|---:|---:|---:|---|
| through_only (pessimistic bound) | -1.27 (0.12) | -0.04 | -1.34 (0.17) | -0.07 | 1058 / 964 | 0 / 100 / 0 % |
| **base = BIG-05** (cancels_behind, 160 ms) | **-1.23 (0.17)** | 0 | **-1.27 (0.23)** | 0 | 1054 / 981 | 11 / 89 / 0 % |
| latency 250 ms | -1.22 (0.26) | +0.00 | -1.34 (0.18) | -0.07 | 1069 / 992 | 11 / 89 / 0 % |
| latency 125 ms | -1.23 (0.16) | -0.00 | -1.33 (0.22) | -0.07 | 1035 / 976 | 11 / 89 / 0 % |
| latency 50 ms | -1.19 (0.22) | +0.04 | -1.18 (0.14) | +0.09 | 985 / 917 | 12 / 88 / 0 % |
| pro_rata queue | -1.23 (0.17) | -0.00 | -1.35 (0.22) | -0.09 | 1054 / 966 | 12 / 88 / 0 % |
| front of queue (fill on touch, optimistic bound) | -1.18 (0.17) | +0.04 | -1.36 (0.18) | -0.09 | 1042 / 976 | 16 / 84 / 0 % |
| cross fills | -1.13 (0.16) | +0.10 | -1.11 (0.18) | +0.16 | 906 / 848 | 8 / 54 / 38 % |
| front + 50 ms | -1.21 (0.21) | +0.01 | -1.24 (0.15) | +0.03 | 980 / 936 | 15 / 84 / 0 % |
| front + 50 ms + cross (optimistic bound) | -1.18 (0.14) | +0.05 | -1.01 (0.10) | +0.25 | 860 / 832 | 11 / 54 / 34 % |
| **pro_rata + 50 ms + cross (most optimistic credible)** | **-1.18 (0.13)** | +0.04 | **-1.00 (0.13)** | +0.27 | 853 / 798 | 10 / 55 / 35 % |

BTC is 99-100 % through fills in every variant without cross fills. Markout at 1 s and 5 s is almost the same
(BTC -0.9 .. -1.0, ETH -1.1 .. -1.2 bps): the adverse move is over within a second of the fill, which no latency in
50 .. 250 ms and no queue rule can avoid. $1M BTC `base` reproduces BIG-05 (-2.47 bps); the $1M variants were not run
(owner limit on CPU, see Runs).

## 4. Do the negative verdicts survive?

| verdict | what it needs | most optimistic credible model gives | survives |
|---|---|---|---|
| BIG-05 (mm_pro, every deposit / tier / venue < 0) | +1.2 bps gross at $10k (more at $1M) | +0.04 / +0.27 bps | **yes** |
| MM-Q01 (quoting candidates +0.10 vs +1.2 needed) | same yardstick, same engine | shift is common to every candidate, < 0.3 bps | **yes** |
| MM-P01 (perps, rebate >= 2 bps needed) | same engine on perps; not rerun here | the through-fill structure is the same kind of quoting; a 2 bps gap is 7x the largest shift seen | yes, by argument (not rerun) |
| MM-X01 (MEXC spot gross -1.2 .. -1.5, maker fee 0) | gross > 0 | not rerun; same engine and strategy, shift <= 0.3 bps would leave it < 0 | yes, by argument (preliminary verdict anyway) |

The fill model is not what keeps `mm_pro` negative: the strategy is filled mainly when the market runs over its quotes,
and those fills lose about 1 bps within a second in every model.

## 5. Changes (commit f5d05e5 + this report), defaults unchanged

- `QueueModel::Front` and `QueueModel::ThroughOnly` (`paper_queue: front | through_only`): bounds for sensitivity runs only.
- Cross fills: `PaperExecution::with_cross_fill`, instance `paper_cross_fill: true`. A resting limit order that the recorded
  opposite side reaches or passes fills as maker at its own price, capped by the opposite size at or through it; size
  already used is not used again while the cross lasts; our orders share it in submission order. Off by default and left
  out of the stored config, so every older config and hash stays the same.
- **Default not changed.** Case for turning cross fills on later: they are a real fill type that the model misses, 25-38 %
  of notional when on. Against it: they move every earlier result (+0.1 .. +0.16 bps here) and need one more check against
  a live venue's fill reports before they become the reference. Recommendation: use `paper_cross_fill: true` as the
  default of new research runs once the owner agrees; keep it off where a run must match an older one. **Agreed by the owner on
  2026-12-23**, see `research/common/README.md`; the check against a live venue's fill reports is still open.
- Tests: `crates/bot_core/src/platform/exec/sim_tests.rs` (5: front fills behind a queue, through_only fills only through,
  a crossing book does not fill without the option, fills once per size shown and resets after the cross, shared size in
  submission order) plus config parsing / storage and `build_account` wiring.
- No clear bug was found in the default rules: rows 1-5 behave as their docs say; rows 7-11 are documented limits.

## Runs (paper / recorded data only, database read-only)

```bash
bash research/sim_01/sens.sh build                 # replay_sim01 in volume mm-build-2
bash research/sim_01/sens.sh run 1                 # the $10k grid above (176 runs, ~30 s each); done 2026-12-22
DEPOSITS=1000000 VARIANTS="base prx50 optcross" bash research/sim_01/sens.sh run 1   # $1M rows: NOT run (owner CPU limit)
python research/sim_01/agg.py                      # out/sens/sens.md
bash research/sim_01/live.sh export && bash research/sim_01/live.sh run && python research/sim_01/live_cmp.py
```

Each replay container runs with `--cpus 1`; keep `run 1` while the owner's one-heavy-container limit holds.

## Note 2026-12-23: warm-up counted twice (BT-02)

`live.sh` and `sens.sh` moved `--from` back by 15 min although `replay` subtracts `--warmup-mins 15` itself, so every replay above
traded from 15 min before its window (+4 % of a 6 h window, +11 / +13 % of W1 / W2). Both scripts are fixed. Binary `replay_sim01`;
the "before" runs made again (W1 and W2 ETH, `base` BTC d07a) equal the stored outputs (same digests).

**Section 3, the headline cells rerun in full** ($10k, 8 windows, `base` and the most optimistic credible variant `prx50`):

| pair | variant | run | fills/h | notional $ | gross bps (SE) | d vs base | net bps | net $/h |
|---|---|---|---:|---:|---:|---:|---:|---:|
| BTC | base | before | 1,088 | 1,803,453 | -1.23 (0.17) | | -8.73 | -32.8 |
| BTC | base | after | 1,042 | 1,726,387 | -1.19 (0.15) | | -8.69 | -31.2 |
| BTC | prx50 | before | 880 | 1,912,256 | -1.18 (0.13) | +0.04 | -8.68 | -34.6 |
| BTC | prx50 | after | 851 | 1,843,826 | -1.14 (0.19) | +0.04 | -8.64 | -33.2 |
| ETH | base | before | 1,014 | 1,694,574 | -1.27 (0.23) | | -8.77 | -31.0 |
| ETH | base | after | 981 | 1,651,719 | -1.34 (0.26) | | -8.84 | -30.4 |
| ETH | prx50 | before | 825 | 2,032,195 | -1.00 (0.13) | +0.27 | -8.50 | -36.0 |
| ETH | prx50 | after | 819 | 1,976,808 | -1.02 (0.16) | +0.32 | -8.52 | -35.1 |

(fills/h = fills / 48 h; the table of section 3 divides by the time from the first replay input and reads lower.)

- Pooled gross moves by at most 0.07 bps, a single window by up to 0.67 bps. **The answer of this report stands**: the most optimistic
  credible model gains +0.04 / +0.32 bps where +1.2 bps are missing. `base` is also the headline cell of BIG-05 and the base of
  MM-Q01, so those two numbers move by the same +0.04 / -0.07 bps. Not measured: the other nine variants and the $1M cells.

**Section 2, live paper against replay, does change.** Both ETH windows rerun (`live_cmp.py`):

| ETH | W1 live | W1 replay before / after | d before / after | W2 live | W2 replay before / after | d before / after |
|---|---:|---:|---:|---:|---:|---:|
| orders/h (all venues) | 20,350 | 22,389 / 20,247 | +10 / -1 % | 19,392 | 22,302 / 19,746 | +15 / +2 % |
| Binance fills/h | 717 | 730 / 754 | +2 / +5 % | 829 | 1,071 / 1,132 | +29 / +37 % |
| Binance notional/h | $21,673 | $20,306 / $20,886 | -6 / -4 % | $18,642 | $27,344 / $28,474 | +47 / +53 % |
| Binance edge vs mid at fill, bps | +0.70 | +1.20 / +1.12 | +0.50 / +0.42 | +0.07 | +0.95 / +0.97 | +0.89 / +0.90 |
| Binance markout 1 s, bps | -0.86 | -1.06 / -0.88 | -0.21 / -0.03 | -1.09 | -1.05 / -1.06 | +0.04 / +0.03 |
| Binance markout 5 s, bps | -1.31 | -1.27 / -1.02 | +0.03 / +0.28 | -0.69 | -1.02 / -1.26 | -0.32 / -0.57 |

- The gap in orders/h was this defect: `orders` never held the muted orders of the warm-up, it held 15 more minutes of trading.
- "The 5 s markout is the same or worse in replay" is no longer true for W1: replay is 0.28 bps better there and 0.57 bps worse in W2.
  The windows point in opposite directions, and a start 15 min earlier alone moved the 5 s markout by about 0.25 bps, so two
  windows cannot show a bias either way. "No sign that replay is more optimistic than the live engine" has to be read as: **not
  shown, in either direction**. The verdicts of section 4 do not rest on it, they rest on section 3.
