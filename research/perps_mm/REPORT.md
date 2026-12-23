# MM-P01 - mm_pro on the recorded perps book: verdict (2026-12-21)

**Window defect in the numbers below (warm-up counted twice): see the note of 2026-12-23 at the end.**

**Answer: no tier that exists makes it pay.** `mm_pro` (toxkeep, the BIG-04 chosen set) quoting one perp on `binance_usdm`
or `bybit_linear` is net < 0 at every retail and VIP maker tier we can read in all but 2 of 60 dev cells; those 2 are
not significant (DSR 0.003) and flip sign on the hold-out. Gross (before fees) is negative in the dev windows in 35 of 40
cells (median -2.3 bps, impact off). Perps are better than Binance spot (-0.4 .. -2.9) only on Bybit BTC/ETH, where the
gross is about -1 .. 0 bps; nothing is positive **and** stable. Break-even is a maker **rebate** (gross negative), not a
fee: about 1-2 bps on Bybit BTC/ETH, 2-4 on SOL/XRP/DOGE, 12+ on Binance BTC. The only rebate tiers that exist (Bybit MM1
-0.2, MM3 -0.5/-0.6, OKX VIP8 -1.0) are what-ifs here (market-maker share not met; OKX not run, see limits) and none of them
reaches break-even on BTC/ETH in the dev windows. Paper / recorded data only.

## What was run
- Code: `mm_pro` accepted a perp only as the hedge leg. Now a lone perp instrument (no `hedge_enabled`) is the quoted
  market (`PERP_SLOT`, engine slot of the first spot venue; orders, positions and fills stay on the perp's instrument).
  Refused: a perp together with spot without hedge; a quoted perp whose contract is not 1 base unit (OKX BTC/ETH: 0.01 / 0.1).
  2 new tests in `mm_pro/tests.rs`. **No new data source was needed:** `replay --source pf` already reads `pf_book` / `pf_trades`
  (F4-14 recorder, 20 levels, ~1 snapshot per second, trades tick by tick); BIG-02 probe runs used it.
- Grid (`research/perps_mm/run.sh`, `windows.txt`, `verdict.py`): venue {binance_usdm, bybit_linear} x symbol {BTC, ETH, SOL,
  XRP, DOGE} x deposit {$10k, $50k, $250k, $1M} (quote 5 % of deposit, max order 10 %, max position 50 %, as BIG-03) x 12
  windows of 6 h without a gap hour (2026-12-07 .. 12-20): 8 dev (a..h), 4 hold-out (H1..H4, read after dev).
  Own impact off for all 480 runs; impact on for $250k / $1M (240 runs), proxy coefficients (Binance spot BIG-03: BTC 0.29,
  ETH 0.74, others 1.5 bps at $100k, sqrt law) because perp impact was not fitted. Latency 80 ms like BIG-05. 15 min warm-up.
- Fees applied after the run (all fills maker): net = gross - maker_bps x notional; tiers: Binance retail 2.0 / VIP3 1.2 /
  VIP9 0; Bybit retail 2.0 / Pro1 0 / MM1 -0.2 / MM3 -0.5; sweep -0.5, -1.0, -2.0 (what-if rebates). Same PSR / DSR as BIG-05
  (N = 360 dev cells x tiers). Reachability: 30-day volume of all symbols of the venue at that deposit.
- Full tables: `research/perps_mm/out/main/{summary.md,verdict.md,verdict.json}` (git-ignored; regenerate with
  `python research/perps_mm/verdict.py`).

## Results (impact off unless stated; gross bps, weighted by notional; dev 8 windows / hold-out 4)
| venue | sym | dev gross range over deposits | hold-out gross range | dev fills ($10k..$1M) |
|---|---|---|---|---|
| binance_usdm | BTC | -14.6 .. -11.6 | -13.2 .. -7.9 | 107 .. 673 |
| binance_usdm | ETH | -3.6 .. +3.8 | -5.3 .. -1.7 | 52 .. 164 |
| binance_usdm | SOL | -1.2 .. +0.1 | +4.7 .. +6.9 | 152 .. 274 |
| binance_usdm | XRP | -3.0 .. -1.5 | +0.3 .. +3.2 | 163 .. 361 |
| binance_usdm | DOGE | -3.7 .. -0.5 | -8.5 .. -3.3 | 173 .. 332 |
| bybit_linear | BTC | -2.2 .. +0.5 | -0.8 .. -0.04 | 804 .. 6140 |
| bybit_linear | ETH | -1.2 .. -0.2 | +0.1 .. +2.8 | 1025 .. 6335 |
| bybit_linear | SOL | -5.0 .. -1.6 | +4.5 .. +12.6 | 1083 .. 5437 |
| bybit_linear | XRP | -4.1 .. +0.06 | -3.2 .. +0.6 | 970 .. 3676 |
| bybit_linear | DOGE | -6.1 .. -2.3 | -5.5 .. +7.7 | 847 .. 5030 |

- **Net > 0 cells.** Retail 2.0 bps: dev 2 of 60 (Binance ETH $1M +1.83, and with VIP3 +2.63, 164 fills, DSR 0.003, hold-out
  gross -1.7 bps; with impact +1.47); hold-out 20 of 60, all driven by symbols that rallied in 12-16 .. 12-20 (SOL, XRP, DOGE
  inventory marked up), not by spread capture. Only reachable real tier that is positive in dev besides that: Bybit Pro1
  (maker 0) on BTC $250k, +0.50 bps, DSR 0.01, hold-out -0.8. Cells positive in both dev and hold-out: 29 of 240 at the
  original sweep, **all at what-if rebates of 1-2 bps** (or Bybit MM tiers on ETH $1M, +0.02 / +0.32 bps net, DSR 0.00).
- **Best DSR of any dev cell x tier: 0.074** (Bybit BTC $250k with a -2.0 bps rebate, what-if). Nothing is significant.
- **Impact** (proxy) moves gross by -0.1 .. -1.0 bps at $250k / $1M; no cell turns positive because of it, and dev gross > 0 drops
  from 5 of 40 to 2 of 20 cells.
- Reachability: at these deposits the 30-day volume of five symbols is $0.1-0.3B: Pro1 ($100M) is reached from $250k on Bybit,
  Binance VIP3 ($50M) from about $50k, VIP9 / Bybit MM shares are not.
- Binance fills are scarce (1 s book snapshots, thick touch: BTC 107 fills in 8 x 6 h at $10k) and mostly adverse, hence
  -8 .. -15 bps on Binance BTC; Bybit gives 8-10x more fills with gross around -1 bps.

## Reading
Same story as BIG-05: the quotes lose before fees (median dev gross -2.3 bps); a perp's lower maker fee is not what is missing,
a rebate larger than the adverse selection is. Where the sign of gross changes between dev and hold-out the driver is the
market's drift during the window (inventory marked at the end, no hedge), which is why the hold-out is "better" on SOL/XRP:
it is not an edge. Reopen only with a maker rebate of >= 2 bps on a liquid perp **and** a quoting change, or the hedged variant.

## Limits
- Funding payments are not simulated (positions are short-lived, a few hours at most; not material against the gaps above).
- Book snapshots are 1 s: queue position and touch moves between snapshots are not seen; BIG-02 / BIG-04 had the same limit on md_book (~0.1-1 s).
- OKX swap not run: contract size 0.01 / 0.1 is refused by the plug-in (guarded, tested); `vip8` -1.0 appears only as the sweep rows.
- Impact coefficients are spot proxies. 12 windows, one fortnight; gross is equity based (includes the open inventory marked at the end).
- Perp maker rebate programs (Binance Futures LP, OKX MM) not read.

## Checks
`cargo test --workspace`: 1493 passed, 0 failed, 72 ignored. `cargo clippy --workspace --all-targets -- -D warnings`: clean.
Leftovers: `research/perps_mm/out/main/` (git-ignored, ~720 run dirs, keep for the report); volume `mm-build-1` (pool); no scratch volumes, containers `--rm`.

## Note 2026-12-23: warm-up counted twice (BT-02)

`run.sh` moved `--from` back by 15 min although `replay` subtracts `--warmup-mins 15` itself, so every run above was allowed to
trade from 15 min before its 6 h window (+4 % of the time). The script is fixed. `run` skips cells that have a `done` marker: a full
rerun needs a new `SET`.

Two cells rerun before and after the fix, Bybit, $1M deposit, impact off, window b (12-07 09:00-15:00Z): SOL has the most fills of
all 480 runs. Binary `replay_mmp01`. "Before" equals the stored output (digests c2b8e42af0311235, 3f1ec4d8bbf39737).

| cell | run | first fill | fills | notional $ | net bps (2.0) | gross bps | net $/h | gross $/h |
|---|---|---|---:|---:|---:|---:|---:|---:|
| SOL | before | 08:49:16Z | 1,361 | 1,066,338 | -13.96 | -11.96 | -248.2 | -212.6 |
| SOL | after | 09:10:19Z | 1,292 | 1,048,829 | -14.45 | -12.45 | -252.6 | -217.6 |
| BTC | before | 09:13:08Z | 1,348 | 867,616 | -2.59 | -0.59 | -37.5 | -8.5 |
| BTC | after | 09:13:08Z | 1,348 | 867,616 | -2.59 | -0.59 | -37.5 | -8.5 |

- SOL: gross 0.49 bps lower, no sign change. BTC: the same trades, because the first fill came after the window had begun.
- The reading (quotes lose before fees, a rebate of about 2 bps is needed) is not in doubt: the shift is small next to the range of
  the table, and here it goes against the strategy. Not measured: the other cells. The few cells near zero can change their sign.
