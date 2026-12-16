# F3 parity report

## L3 closed loop (F3-17)

### Rules, fixed before the first control run (2026-12-14)

Written when 5 of the 48 paired runs had been seen and before any code of the control existed. Not changed afterwards.

**Compared:** old `backtest` against `replay` with the `mm` plug-in, commit 151dd3c, 8 windows x 3 warmups (15 / 30 / 45 min) x ETH
and BTC, honest paper profile, recorded regimes, loss limits out of reach on both sides. `replay` starts at `from - warmup` with
warmup 0, because it mutes orders in its own warmup while `backtest` trades through it.

**Tolerances** (docs/plan.md, F3 parity table): orders +-5 %, fills and notional +-10 %, venue share +-5 pp, edge +-0.3 bps, 5 s
markout +-0.5 bps. Net bps is shown with its standard error and not gated. Value compared: the mean over the 24 runs of a pair.
Choices the table leaves open: venue share is the share of the notional; edge and markout are weighted by notional.

**Window:** fills, notional, shares, edge, markout and net are measured in `[from, to)` by arrival time, without the warmup, on every
side. Orders are those that came to rest, warmup included on every side, because `backtest` has no other count. Notional stands
beside the fill count: the platform fills an order in parts, so the count alone says little.

**Controls** (`backtest --control`):
- `shadow` is the control of the gate. The old run is unchanged; its order commands also go to `PaperExecution`, whose fills are
  recorded and not fed back. Known limit: the old engine does not see the shadow fills, so its commands follow the inventory of
  the old fills, not that of the shadow.
- `closed` is information only. The old engine, router and risk manager trade against `PaperExecution`. It never excuses a miss.
- Latency, fees and engine settings of both are those of `replay`; both are printed side by side below.

**A miss counts as explained** only if `replay` against `shadow` is inside the same tolerance for that metric and pair, with
`shadow` in the place of the old side. Anything else is a miss of the port. `agg.py --gate` applies exactly this rule.

### Result (2026-12-14): gate NOT PASSED

48 of 48 paired runs, 96 of 96 control runs. `bash closed_loop.sh && python agg.py --gate` ends with exit 1: **the number of orders
misses on both pairs and the fill-model control does not explain it.** Everything else is inside its tolerance or shows the same gap
in the control.

Mean over the 24 runs of a pair, `+-` = standard error over the 8 windows.

| BTC | old | new | new - old | limit | shadow - old | new - shadow | new - closed | verdict |
|---|--:|--:|--:|--:|--:|--:|--:|---|
| orders | 130,992 | 121,260 | -7.43 +-3.41 % | 5 | 0.00 % | -7.43 +-3.41 % | -7.40 +-3.39 % | **MISS** |
| fills | 1,432 | 10,917 | +663 +-181 % | 10 | +696 +-195 % | -4.23 +-2.35 % | -1.87 +-0.99 % | same in the control |
| notional, USD | 521,472 | 419,932 | -19.47 +-6.37 % | 10 | -16.06 +-4.98 % | -4.07 +-1.95 % | -3.61 +-1.43 % | same in the control |
| share Binance | 80.74 | 86.02 | +5.28 +-1.04 pp | 5 | +5.00 +-0.58 pp | +0.28 +-0.58 pp | +0.70 +-0.58 pp | same in the control |
| share Coinbase | 12.57 | 9.33 | -3.23 +-0.62 pp | 5 | -3.36 +-0.48 pp | +0.12 +-0.28 pp | -0.27 +-0.25 pp | inside |
| share Kraken | 6.70 | 4.65 | -2.05 +-0.56 pp | 5 | -1.65 +-0.28 pp | -0.40 +-0.45 pp | -0.43 +-0.43 pp | inside |
| edge, bps | 2.37 | 2.47 | +0.10 +-0.02 | 0.3 | +0.00 +-0.02 | +0.10 +-0.02 | +0.02 +-0.01 | inside |
| markout 5 s, bps | -1.20 | -1.24 | -0.04 +-0.05 | 0.5 | -0.11 +-0.04 | +0.07 +-0.04 | -0.01 +-0.01 | inside |
| net, bps | -13.02 | -11.85 | +1.17 +-0.24 | - | +2.19 +-1.19 | -1.01 +-1.17 | +0.18 +-0.16 | not gated |

| ETH | old | new | new - old | limit | shadow - old | new - shadow | new - closed | verdict |
|---|--:|--:|--:|--:|--:|--:|--:|---|
| orders | 162,341 | 148,963 | -8.24 +-3.38 % | 5 | 0.00 % | -8.24 +-3.38 % | -8.19 +-3.38 % | **MISS** |
| fills | 1,963 | 9,800 | +399 +-81 % | 10 | +424 +-90 % | -4.64 +-2.58 % | -4.49 +-1.96 % | same in the control |
| notional, USD | 497,777 | 373,899 | -24.89 +-5.71 % | 10 | -20.11 +-4.12 % | -5.98 +-2.34 % | -4.72 +-1.76 % | same in the control |
| share Binance | 84.89 | 87.26 | +2.36 +-0.63 pp | 5 | +2.01 +-0.44 pp | +0.35 +-0.29 pp | +0.54 +-0.26 pp | inside |
| share Coinbase | 11.33 | 9.01 | -2.32 +-0.44 pp | 5 | -1.81 +-0.37 pp | -0.50 +-0.32 pp | -0.81 +-0.29 pp | inside |
| share Kraken | 3.78 | 3.73 | -0.05 +-0.33 pp | 5 | -0.20 +-0.21 pp | +0.15 +-0.19 pp | +0.27 +-0.18 pp | inside |
| edge, bps | 2.05 | 2.25 | +0.20 +-0.05 | 0.3 | +0.08 +-0.02 | +0.12 +-0.04 | +0.08 +-0.04 | inside |
| markout 5 s, bps | -1.36 | -1.47 | -0.11 +-0.08 | 0.5 | -0.13 +-0.04 | +0.02 +-0.06 | -0.01 +-0.02 | inside |
| net, bps | -12.16 | -11.82 | +0.34 +-0.20 | - | -0.68 +-2.23 | +1.02 +-2.31 | +0.08 +-0.07 | not gated |

### The order miss: position cap per venue (F3-34)

The risk gate of the platform caps the position on **each venue** at `max_position_usd` (5,000 USD). The old bot caps only the net
position over the three venues. When a venue is at its cap, the gate refuses the order that would add to it. The plug-in hands the
refusal to the engine's reject backoff (1 s, doubled up to 30 s, `quoting/core.rs`), so one refusal keeps that side of that venue
empty for up to 60 quote cycles.

| orders at rest, 24 runs | closed control | new | gap | refusals | orders lost per refusal |
|---|--:|--:|--:|--:|--:|
| BTC Binance | 306,112 | 301,153 | -1.6 % | 994 | 5 |
| BTC Coinbase | 1,103,505 | 992,990 | -10.0 % | 2,813 | 39 |
| BTC Kraken | 1,733,127 | 1,616,091 | -6.8 % | 1,788 | 65 |
| ETH Binance | 397,305 | 377,164 | -5.1 % | 2,960 | 7 |
| ETH Coinbase | 1,556,721 | 1,271,160 | -18.3 % | 4,258 | 67 |
| ETH Kraken | 1,939,994 | 1,926,784 | -0.7 % | 160 | 83 |

- All 12,973 refusals have the code `max_position`; no other limit ever acted.
- 99.8 % of the gap (550,532 of 551,422 orders) is on a venue of a run with at least one refusal. The 79 venue-runs without a refusal
  differ by 890 of 3.67 million orders (-0.02 %).
- The 19 runs without any refusal (11 BTC, 8 ETH) have the orders of the closed control within 0.05 %. In 10 of the 11 BTC runs the
  notional is equal to two decimals of a percent as well; the eleventh (d27 w15) is +3.1 %, cause not looked for.
- The worst runs are ETH d23a (-24 to -28 %) and BTC d23b (-19 to -22 %).
- Not proven by a run without the venue cap: the config cannot switch it off alone, because the same value also sets the skew and the
  net cap of the plug-in.

**What the cap prevents.** Largest position per run at the last fill price, warmup included, start from zero, deposit 10,000 USD:

| USD, median / maximum of the 24 runs | one venue | gross, all venues | net |
|---|--:|--:|--:|
| BTC old bot | 11,875 / 56,629 | 23,898 / 114,407 | 2,493 / 3,280 |
| BTC old engine on `PaperExecution` | 7,433 / 25,382 | 14,137 / 50,560 | 2,460 / 3,241 |
| ETH old bot | 13,846 / 45,213 | 26,854 / 89,572 | 2,439 / 3,305 |
| ETH old engine on `PaperExecution` | 11,622 / 23,950 | 23,053 / 46,990 | 2,371 / 3,809 |

The old bot looks flat but is long on one venue and short on another, gross up to eleven times the deposit. A spot account cannot
be short without borrowing or a stock of coins. So the cap is not a porting error to be removed for the sake of the table: whether it stays is the decision of
F3-34, and a larger gross exposure is the owner's.

### Fill model

`PaperExecution` gives 5 to 8 times the fills and 16 to 20 % less notional for **the same order commands** (shadow against old): it fills
at most the size of each print, the old paper venue fills the whole order. Behind that, the port itself is 4 to 6 % below the control in
notional, and that goes with the refusals: in the runs without one the mean difference to the closed control is +0.3 % (BTC) and
-0.1 % (ETH).
Old paper results and those of the platform must not be compared on fill count or turnover.

### Settings of the two engines

| | old `backtest` | `PaperExecution` (`replay`, shadow, closed) |
|---|---|---|
| maker fee, bps: Binance / Coinbase / Kraken | 7.5 / 25 / 40 | 7.5 / 25 / 40 |
| order and cancel latency, ms | 80 / 50 / 60 | 80 / 50 / 60 |
| market data latency, ms | 80 / 50 / 60 | 80 / 50 / 60 |
| fill | `Queue`, whole order | queue, at most the print |
| tick ETH | not rounded | 0.01 on all three |
| tick BTC | not rounded | 0.01 / 0.01 / 0.1 |
| lot ETH | not rounded | 0.0001 / 1e-8 / 1e-8 |
| lot BTC | not rounded | 0.00001 / 1e-8 / 1e-8 |

Ticks and lots are those of 2026-12-14, not of the recorded days.

### Pauses for stale books

Both sides pause a venue when its book is older than 500 ms, by the same code. On the recorded books they pause equally, so the
comparison is not affected:

| pauses in 6 h 15 min, old / new | Binance | Coinbase | Kraken |
|---|--:|--:|--:|
| ETH d23a w15 | 6 / 5 | 470 / 469 | 800 / 798 |
| ETH d07a w15 | 3 / 2 | 481 / 480 | 234 / 233 |
| BTC d23b w15 | 10 / 9 | 265 / 263 | 516 / 515 |

**Live it is different, and this report does not cover it.** In the two hours before 2026-12-14 12:43Z `strategy-host` (all instances)
logged 5,242 pauses for Binance, 1,892 for Coinbase and 2,507 for Kraken. The old `bot` (ETH) logged 0 / 117 / 189, `bot-btc` none.
Cause, found by F3-33 (f): a VPN on the machine from 08:56Z to 13:01Z. Sockets opened in that window got their books a median 34 s late
and in bursts. The recorder's sockets were older and did not go through it, so the recorded books are not affected. Counted here
afterwards: from 13:02Z to 13:25Z `strategy-host` logged 1 pause for Binance, 32 for Coinbase and 42 for Kraken; `bot` 0 / 28 / 3.
Live fills of `strategy-host` between 09:26Z and 13:02Z of that day must not be used for parity (F3-V03).

### Limits

- The shadow's commands follow the inventory of the old fills, so its own inventory drifts. Its net (+-1.2 and +-2.2 bps) says nothing.
- Both sides trade through the warmup and have the loss limits out of reach. Runs with a muted warmup or with active limits: not done.
- The same recorded books for both sides, from the old bot's recorder. Differences of the live feeds are not part of L3.
- `agg.py` reproduces the numbers of `backtest` within 3 fills, 0.008 bps edge and 0.013 bps net per run.

### Builds

`backtest` 151dd3c (old side), `replay` b0bba41, controls e8cf130. 16 of the `replay` runs were made with 151dd3c, before the gzip fix of the
Binance catalog. Three of them were repeated with b0bba41 and have the same digest: ETH d26a w30, ETH d23a w15, BTC d23a w15.
The shadow run leaves the fills of the old side unchanged in all 48 runs (checked by `closed_loop.sh`).

### Verdict

- **Port of `mm` (decisions, orders, edge, markout):** no difference found apart from the venue cap.
- **Fill model:** different by design, measured above.
- **Gate L3:** not passed, on orders. It can pass only after the decision of F3-34, or with the difference accepted and written down there.

## F3-34: `mm` quotes within the position cap of each venue (2026-12-14)

The plug-in computes the largest order the risk gate would let through per venue and side (`Mm::room`) and the engine cuts the quote to it;
a side without room for the smallest order is not quoted. Orders whose cancel is on its way count, as in the gate. The old side and the
controls are those of F3-17, `replay` is ba1a4c6, 48 of 48 runs, tolerances unchanged.

**Gate L3: PASSED** (`agg.py --gate` exit 0). Refusals of the gate: 12,973 -> 0.

| new against old | limit | BTC before | BTC now | ETH before | ETH now |
|---|--:|--:|--:|--:|--:|
| orders | 5 % | -7.43 % | -3.12 +-1.54 % | -8.24 % | -3.22 +-1.16 % |
| notional | 10 % | -19.47 % | -19.08 +-6.18 % (control) | -24.89 % | -26.25 +-6.29 % (control) |
| notional, against the shadow | 10 % | -4.07 % | -3.60 +-1.89 % | -5.98 % | -7.68 +-2.99 % |
| share Binance | 5 pp | +5.28 | +5.23 +-0.95 (control) | +2.36 | +2.06 +-0.74 |
| edge, bps | 0.3 | +0.10 | +0.09 +-0.02 | +0.20 | +0.20 +-0.05 |
| markout 5 s, bps | 0.5 | -0.04 | -0.03 +-0.04 | -0.11 | -0.13 +-0.08 |
| net, bps, not gated | - | +1.17 | +1.14 +-0.23 | +0.34 | +0.27 +-0.22 |

"control" = outside the limit, same gap in the fill-model control. Fills: as in F3-17, outside and explained by the control.
The notional of ETH did not come back: at the cap the order is smaller or missing, and that is the purpose of the cap.

### The cap apart from a fault of the port

`cap_share.py`, three sides on the same fill model: the old engine (closed control), `replay` built with `nocap.patch` (no venue cap and no
leverage cap, a diagnostic build only), and `replay` as it is.

| 24 runs each | control | no cap | new | port (no cap / control) | cap (new / no cap) | largest position, no cap / new |
|---|--:|--:|--:|--:|--:|--:|
| BTC orders | 3,142,744 | 3,142,645 | 3,045,634 | -0.00 % | -3.09 % | 23,407 / 5,020 USD |
| ETH orders | 3,894,020 | 3,894,025 | 3,770,760 | +0.00 % | -3.17 % | 20,239 / 5,069 USD |
| BTC notional | | | | +0.09 % | -3.28 % | |
| ETH notional | | | | -0.22 % | -5.92 % | |

- The port has no fault of its own in the number of orders: single runs are within 0.10 %. Notional of single runs differs by -2.7 to +3.0 %.
- This also proves the cause given in F3-17, which had no run without the cap.
- Most of the cap falls on Coinbase (orders -3.8 % BTC, -6.6 % ETH); ETH on Kraken never reaches it.
- The largest position is above 5,000 USD only through the price: it is valued at the last fill, the gate at the mid of the order.

### Limits

- The net cap over the venues (`check_net`) still rejects inside the plug-in and then backs off, as the `bot` does.
- A side left out is not logged. Whoever looks at the dashboard sees a missing quote without a reason (F3-22).
- A fast market near the cap drops a side for one cycle: the replaced order still counts until its cancel has arrived.

### `mm_parity` compares without the cut

`mm_parity` (F3-16) compares the plug-in with the old engine command by command and saw the cut as a difference: 4 of its 9 tests failed.
The `bot` has no cap per venue, so there is nothing to compare. The parameter `venue_room` (default `true`) switches the cut off, only
`mm_parity` sets it to `false`, and its `summary.json` says so in the line `venue_room`. The risk gate does not know the parameter: without
the cut it refuses what is above a cap, as before F3-34.

- All 9 tests of `mm_parity` pass. A test pins the default and that `mm-eth` and `mm-btc` do not set the parameter.
- The default behaves as before the parameter: ETH d23a, warmup 15 min, `replay` at ec6550f against ba1a4c6 has the same digest
  (`961b82eceb7cdcbd`), and fills, equity, markouts and orders are equal byte for byte. The table above needs no new runs.
- Not run again: `mm_parity` on the golden windows (`decision.sh`). Done in F3-26, below.

## F3-26: L2 on the golden windows after F3-34 (2026-12-16)

`BT_IMAGE=f332-rust:1.96 BT_TARGET_VOL=mm-f326 BT_BIN=mm_parity_f326 bash research/f3_parity/decision.sh` at 6958560 (develop 872e520
+ F3-26: serde_json 1.0.157, guards, no change of `mm`, `quoting` or the engine), exit 0. `summary.json` of all 16 runs says
`venue_room: false`. Same result as F3-16: 3,223,040 commands compared, 61 differ, **99.9981 % identical, 0 unexplained, L2 PASSED**.

| run | compared | match % | same tick | follows | stale | run | compared | match % | same tick | follows | stale |
|---|--:|--:|--:|--:|--:|---|--:|--:|--:|--:|--:|
| eth d23a | 238,814 | 100.0000 | 0 | 0 | 16 | btc d23a | 175,655 | 100.0000 | 0 | 0 | 68 |
| eth d23b | 258,001 | 100.0000 | 0 | 0 | 21 | btc d23b | 213,014 | 100.0000 | 0 | 0 | 23 |
| eth d26b | 182,740 | 100.0000 | 0 | 0 | 28 | btc d26b | 141,150 | 100.0000 | 0 | 0 | 156 |
| eth d26a | 181,962 | 100.0000 | 0 | 0 | 28 | btc d26a | 143,415 | 99.9986 | 2 | 0 | 370 |
| eth d27 | 175,970 | 100.0000 | 0 | 0 | 67 | btc d27 | 131,446 | 99.9939 | 5 | 3 | 261 |
| eth d06 | 249,431 | 100.0000 | 0 | 0 | 15 | btc d06 | 227,674 | 99.9991 | 2 | 0 | 0 |
| eth d07a | 243,100 | 99.9992 | 2 | 0 | 8 | btc d07a | 224,301 | 100.0000 | 0 | 0 | 9 |
| eth d07b | 232,357 | 100.0000 | 0 | 0 | 15 | btc d07b | 204,010 | 99.9770 | 8 | 39 | 2 |

Control 100 % in every run; unexplained, foreign, refused and old / plug-in mismatches 0 in every run.

## L4 live (F3-V03, 2026-12-16): WAITING for windows, and the two windows that exist are OUTSIDE

`bash research/f3_parity/live.sh --gate` (read only: one SELECT per pair, `default_transaction_read_only=on`; no container touched). Exit 3 =
waiting. Tolerances from the plan, fixed before the run: orders/h +-10 %, fills/h +-20 %, edge +-0.5 bps.

**Method.** The span is cut into 5-minute buckets. A bucket is *active* when both sides created >= 50 orders in it (old: `order_events`
CREATED, new: `tm_orders`). Anything else is *halted* (killed, locked, stopped, not started) and is excluded and printed with its hours. A
bucket holding a restart or state event of `mm-*` (or the `bot` restart 2026-12-16 02:03:29Z) is bridged and left out of the counts. A
window = a run of non-halted buckets with >= 1 h of active buckets, cut into equal parts when it is longer than 6 h. Edge is measured the
same way on both sides (the new side stores no quote mid): notional-weighted `side * (mean mid of binance/coinbase/kraken at fill time, from
`md_book`, <= 10 s old) - price`. So it is not the L3 edge (decision-time mid); only the old-minus-new difference is gated. 5 s markout
is shown, not gated (`fill_markouts.markout_usd` vs `st_markouts.markout_bps`).

**Windows that exist** (both sides trading, 2026-12-14 .. 2026-12-15; the last 02:44Z today has none):

| pair | win | UTC | h | orders/h old / new | d % | fills/h old / new | d % | usd/h old / new | edge old / new, bps | d bps | verdict |
|---|--:|---|--:|--:|--:|--:|--:|--:|--:|--:|---|
| mm-eth vs bot | 1 | 12-14 09:30 .. 14:30 | 4.92 | 18,895 / 23,966 | +26.8 | 109 / 265 | +143 | 22,001 / 11,869 | +0.35 / -0.20 | -0.55 | OUTSIDE |
| mm-eth vs bot | 2 | 12-15 00:40 .. 07:00 | 5.58 | 19,134 / 20,331 | +6.3 | 142 / 1,363 | +861 | 23,369 / 36,880 | +0.38 / +1.10 | +0.72 | OUTSIDE |
| mm-btc vs bot-btc | 1 | 12-14 09:30 .. 13:45 | 4.25 | 18,337 / 21,725 | +18.5 | 66 / 127 | +91 | 20,989 / 5,252 | +0.38 / +0.57 | +0.18 | OUTSIDE |
| mm-btc vs bot-btc | 2 | 12-15 00:30 .. 04:55 | 4.08 | 18,709 / 21,991 | +17.5 | 86 / 1,527 | +1,671 | 24,206 / 33,741 | +0.81 / +1.59 | +0.78 | OUTSIDE |

Each pair has 2 of the 3 windows required, so **no PASS and no FAIL is claimed: waiting for windows.** Halted time excluded (printed by the
script): ETH 29.67 h (old side inactive 12-14 14:30 .. 12-15 00:30, new side from 12-15 07:05), BTC 32.33 h (old inactive 12-14 13:50 ..
12-15 00:30, new side from 12-15 05:00). Restart buckets bridged: ETH 1.17 h, BTC 0.67 h. The `-fast` instances are not compared.

**Why the 3rd window does not exist, and who unblocks it (nothing here was cleared, restarted or sent):**
- `bot` (ETH): starts HALTED, persisted kill since 12-15 11:23Z (`daily_loss_pct: loss 300.01 > limit 300.00`, log of the 02:03Z restart).
  Only the owner's PIN clears it. `bot-btc`: persisted kill since 12-15 08:33Z, same.
- `mm-btc`: stored kill (`not restored: order mm-btc-5-60749 is filled 0.00749000, its fills say 0.00772000`), owner PIN. So BTC is
  **blocked: owner PIN** on both sides.
- `mm-eth`: not killed, but "not started" since the host restart 12-15 14:04Z (locked until 12-16 00:00Z at that moment); the host has not
  been restarted since, so it is idle even though the lock is over. It needs a strategy-host restart (not done here).
- After both sides run again, the 3rd window exists 1 h after the restart at the earliest (the script prints the count each run).

**Deviations in the two windows each (the numbers are real, not a gate verdict):**
1. **Fill count, new >> old, by 2x to 17x.** The new side books many small partial fills (ETH 12-15 01:00..07:00: about $20-37 average
   per fill against $110-235 on the old side) while the notional is of the same size (ETH win 2: 36.9k vs 23.4k per hour) or lower (win 1: 11.9k
   vs 22.0k; BTC win 1: 5.3k vs 21.0k). Fills are therefore not like for like (fill model of `PaperExecution` against the old paper fill);
   the L4 fills tolerance is probably the wrong yardstick unless per-order or notional is compared. Not decided here: for the owner/orchestrator.
2. **Orders/h** is +6 % .. +27 % on the new side: two windows inside the +-10 % (ETH win 2 only), three outside.
3. **Edge** differs by -0.55 .. +0.78 bps; the new side is higher on 12-15 (+0.7 bps) in both pairs, in line with its many small fills.
4. **Same settings are not proven.** The image and settings the host ran on 12-14 are not in the database, so it is not known whether
   the F3-34 venue cap was already active in these windows. Read this as an indication, not as the L4 result.

**Limits.** No gate was tuned after seeing the numbers (thresholds 50 orders / 5 min, 1 h minimum, 6 h maximum were set in the script
before the first run). Active-by-orders is data-derived, so a stale-book pause of the whole 5 min would also read as halted. The windows of one
run share market conditions; the 3 windows needed are not independent samples.
