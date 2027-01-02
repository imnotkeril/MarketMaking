# MM-X01 - mm_pro on MEXC spot (maker fee 0): first look (2026-12-22), confirmed on 24 h (2026-12-23)

> **Update 2026-12-23: confirmed on 24 h without a gap, no longer preliminary for this day.** See "Rerun on 24 h" at the end. The text below is the first look.

**Answer: gross is negative on MEXC too.** All 16 cells (BTC / ETH x $10k / $50k deposit x dev / hold-out) lose
**-1.2 .. -1.5 bps before fees**. Maker fee is 0 and no taker fill happened, so net = gross: the zero fee does not
rescue `mm_pro` (BIG-05 Binance: gross -0.4 .. -2.5). **Verdict is preliminary: only ~3.5 h of usable data** (the
task's bar is 24 h), no impact model for MEXC, queue model on a 2 Hz book. The sign is stable in every window
(24 of 24 window x cell values between -1.1 and -1.6 bps), so more hours will most likely tighten the SE, not flip the sign.
Paper / recorded data only; no key, no live call.

## Data coverage (honest)
Recorder `record-mexc`, tables `mdx_book` (BTC/USDT, ETH/USDT, top 20 levels, ~2 rows/s) and `mdx_trades`.
Queried 2026-12-22 02:51Z, read-only:

| segment (UTC) | length | rows BTC book | note |
|---|---|---|---|
| 12-21 00:33:13 .. 00:59:18 | 26 min | 2,971 | recorder start |
| gap 00:59 .. 03:33 | 2 h 34 min | 0 | Docker down |
| 12-21 03:33:54 .. 06:39:19 | 3 h 05 min | 3,131 + 7,199 + 7,200 + 4,720 | full rate (7,200/h = 2 Hz) |
| gap 06:39 .. 12-22 02:40 | 20 h 01 min | 0 | Docker down (restarted by orchestrator 7) |
| 12-22 02:40 .. 02:51+ | 11 min so far | 1,277 | recorder resumed, too short to use |

**Usable: 3 h 31 min** (26 min + 3 h 05 min) of the 26 h since the start. Trades are present in the same hours (BTC 4.6k-10.8k
rows / h). Windows inside the usable segments: 5 dev (105 min) + 2 hold-out (80 min) = 185 min traded, 10 min warm-up each
(the replay adds the warm-up in front of the segment, so the first minutes of some warm-ups are empty; orders are muted until `from`).

## Setup
- Instances: `research/venue_v01/mmpro-mexc-{btc,eth}.yaml` via `research/mexc_mm/run.sh` (BIG-04 toxkeep set, fee tier `mexc_spot retail`:
  maker 0, taker 5 bps, latency 125 ms placeholder). `replay --source md --md-tables mdx`, 10 min warm-up.
- Deposit $10k = the yaml as is (quote 10 % = $1,000, max position $5k, max order $1k). $50k = deposit, max position, max order x5.
  Loss limits out of reach (0.99), as in BIG-05.
- **Two deviations, both forced:** (1) `touch: true` switched off: the md source has only book + trades streams (`replay` `check_streams`),
  so the F3-31 touch fast path (BBO stream) cannot run on this data; mm_pro follows the 500 ms book instead. (2) Code fix: `mm_pro` refused
  `mexc_spot` ("quotes binance_spot, coinbase_spot, kraken_spot"); a lone `mexc_spot` book now takes the engine's first slot like the lone
  perp of MM-P01 (`mm_pro/mod.rs`, test `should_quote_a_lone_mexc_spot_book_and_refuse_it_next_to_others`).
- Windows fixed in `windows.txt` **before any result was read**: dev = a1 (12-21 00:43:30-00:58:30), d1-d3 (03:45-05:15, 30 min each);
  hold-out = h1 (05:15-05:55), h2 (05:55-06:35). Nothing was tuned on either set, so the split only guards against reading
  numbers first. The tox sensitivity below was added after the main table and is reported as such.
- Net = equity - deposit (open position marked); gross = net + fees; bps over fill notional. Sharpe on 10-min equity blocks
  (6 windows are too few); PSR(SR>0) and DSR, N = 8 cells x sets, SR0 = 1.75 per block.

## Result (`python research/mexc_mm/agg.py`, out/summary.md)
| set | pair | deposit | windows (min) | fills (taker) | notional | gross bps | net bps (SE over windows) | $/h | markout 30 s bps | SR / 10 min | PSR | DSR |
|---|---|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| dev | btc | $10k | 4 (105) | 4371 (0) | $860k | -1.41 | -1.41 (0.04) | -69 | -1.36 | -3.55 | 0.000 | 0.000 |
| dev | btc | $50k | 4 (105) | 7122 (0) | $2.74M | -1.48 | -1.48 (0.06) | -232 | -1.38 | -2.58 | 0.000 | 0.000 |
| dev | eth | $10k | 4 (105) | 5256 (0) | $860k | -1.39 | -1.39 (0.04) | -68 | -1.09 | -5.55 | 0.000 | 0.000 |
| dev | eth | $50k | 4 (105) | 8147 (0) | $2.59M | -1.47 | -1.47 (0.05) | -218 | -1.12 | -3.23 | 0.000 | 0.000 |
| hold-out | btc | $10k | 2 (80) | 3037 (0) | $557k | -1.22 | -1.22 (0.05) | -51 | -1.39 | -3.11 | 0.000 | 0.000 |
| hold-out | btc | $50k | 2 (80) | 4687 (0) | $1.71M | -1.27 | -1.27 (0.17) | -163 | -1.32 | -2.25 | 0.000 | 0.000 |
| hold-out | eth | $10k | 2 (80) | 3361 (0) | $547k | -1.47 | -1.47 (0.05) | -60 | -1.40 | -2.18 | 0.000 | 0.000 |
| hold-out | eth | $50k | 2 (80) | 5159 (0) | $1.70M | -1.45 | -1.45 (0.09) | -185 | -1.59 | -1.64 | 0.000 | 0.000 |

- Hold-out = dev in sign and size (-1.2 .. -1.5). Gross ~ 30 s markout: the loss is adverse selection after the fill, not the fee.
- Larger quotes lose the same bps on 3x the notional, so $/h grows with size; the replay has **no own-impact model on MEXC**
  (BIG-03 coefficients exist for Binance / Coinbase / Kraken only), so $50k is, if anything, optimistic.
- Turnover is huge: ~$420-490k notional per hour at a $10k deposit (~40-50x deposit per hour), 0 taker fills (mm_pro does not hedge on spot).
- Toxic pull barely fired at the config's `tox_flow_usd` 100,000 (1-3 pulls per window): MEXC prints ~3 trades/s, a $100k / 2 s flow is rare.
  **Sensitivity (added after the main table):** `tox_flow_usd` 10,000, $10k deposit, same windows, pulls now fire (~30-90 per window):
  gross dev BTC -1.19 / ETH -1.36, hold-out BTC -1.28 / ETH -1.35 bps (out/tox10k). Tox helps by <= 0.2 bps; sign unchanged.
  (BIG-05 used 40,000 for ETH, this yaml has 100,000; kept as given.)

## What this does and does not say
- Does: with fee 0, plain touch quoting + queue keep + tox pull still has gross ~ -1.3 bps on a venue that is far thinner and slower than Binance
  in our model. The maker-fee-0 "break-even" needs **gross >= 0**; it is -1.2 .. -1.5. A rebate of > 1.5 bps would be needed, MEXC has none.
- Does not: say anything about 24 h cycles, quiet nights, news; one 3 h evening-to-morning slice (00:33-06:39Z, a quiet Asia/EU-night stretch) is all there is.
- Optimistic biases (all push towards better gross, so the true number is likely worse): 125 ms placeholder latency not measured from this
  host; fills from 100 ms aggregated prints and a 500 ms depth sample (no BBO), queue model coarse; no own impact.
- Pessimistic bias: touch fast path off (BIG-05 / LAT-05b: worth < 0.05 bps per fill, so not a rescue).

## Reproduce / extend
```bash
research/mexc_mm/run.sh build && research/mexc_mm/run.sh run 3     # Docker, pool volume mm-build-2, read-only DB via the main .env
python research/mexc_mm/agg.py [dir]                                # out/summary.{md,json}
```
When the recorder has >= 24 h without gaps: add windows (labels starting with `h` are hold-out) to `windows.txt`, rerun; the
recorder resumed 12-22 02:40Z, so a clean day is possible from ~12-23 03:00Z. Next questions (not run here): measured MEXC latency, a
BBO-grade recording (the MEXC `bookTicker` pb channel) to test the touch path, quote-side ideas that lift gross by >= 1.5 bps first.

## Checks and leftovers
See the end of this file for the test and clippy counts. Left behind: git-ignored `research/mexc_mm/out/` (16 MB), binary `replay_x01` in
pool volume `mm-build-2`. Removed: nothing else created (no scratch DB, no new volume; containers `--rm`).

### Check results (2026-12-22, image f332-rust:1.96 `--offline`, pool volume mm-build-2)
- `cargo test --workspace --offline`: **1515 passed, 0 failed, 72 ignored** (develop 1514 / 0 / 72, +1 new test).
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: clean (Finished, no warnings).

## Rerun on 24 h without a gap (2026-12-23)

**Answer: still negative.** All 48 window x cell values lie between -0.92 and -2.27 bps before fees; the maker fee is 0 and there was no
taker fill, so net = gross.

- Data: `mdx_book` / `mdx_trades` 2026-12-22 07:00Z .. 12-23 07:00Z, no gap above 10 min. 12 windows of 2 h, dev = first 16 h, hold-out =
  last 8 h, fixed in `windows_24h.txt` and committed (f92af32) before any result was read. Same instances, same settings, nothing tuned.
- Replay built from f92af32 (develop with INT-P10 and INT-P11; `vol_sampling` at its default).

| set | pair | deposit | fills | notional | gross = net bps (SE over windows) | $/h | markout 30 s bps |
|---|---|---:|---:|---:|---:|---:|---:|
| dev | btc | $10k | 26,734 | $6.4M | -1.56 (0.14) | -62 | -2.23 |
| dev | btc | $50k | 42,257 | $22.7M | -1.68 (0.14) | -239 | -2.04 |
| dev | eth | $10k | 26,794 | $6.9M | -1.59 (0.12) | -68 | -2.15 |
| dev | eth | $50k | 44,135 | $23.6M | -1.71 (0.13) | -252 | -2.14 |
| hold-out | btc | $10k | 10,097 | $3.0M | -1.29 (0.12) | -49 | -1.19 |
| hold-out | btc | $50k | 16,051 | $10.9M | -1.41 (0.14) | -193 | -1.29 |
| hold-out | eth | $10k | 11,272 | $3.2M | -1.45 (0.13) | -57 | -1.50 |
| hold-out | eth | $50k | 17,953 | $10.5M | -1.50 (0.13) | -197 | -1.66 |

- The size of the loss agrees with the first look (-1.2 .. -1.5). The two worst windows of every dev cell are 19:00-23:00Z (-1.9 .. -2.3).
- What it does not say: one weekday only; the biases listed above (placeholder latency, no own impact, no touch path) are unchanged.
- **Window defect, found and fixed in this rerun:** `run.sh` moved `--from` back by the warm-up, and `replay` subtracts the warm-up itself, so
  trading began 10 minutes before each window. The table above is from the corrected `run.sh` (the first pass of this rerun gave -1.32 .. -1.68 bps
  and about 8 % more $/h). The first look above was made with the defect: its bps stand, but its fills, notional and $/h contain up to
  10 extra minutes per window (up to 38 % of the dev minutes, 25 % of the hold-out minutes) and are too high by about that much.
- Verdict: `mm_pro` as it is does not earn on MEXC spot BTC / ETH at zero maker fee. More hours of the same setup are not worth the compute.

```bash
WINDOWS="$PWD/research/mexc_mm/windows_24h.txt" REL=research/mexc_mm/out/h24 research/mexc_mm/run.sh run 1   # about 6 minutes
# table: agg.main(Path("research/mexc_mm/out/h24"), Path("research/mexc_mm/windows_24h.txt")) from agg.py
```
