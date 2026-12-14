# S3-B04 parameter tuning (2026-12-12)

**Verdict: nothing is adopted.** The best of 96 configs beats the current one by +3.5 bps in training and +2.9 bps on the hold-out, but
it still loses 9-10 bps per $ traded, fails the deflated Sharpe test, and gains almost only by quoting less on Coinbase and Kraken.
Defaults stay as they are.

## Setup
- Grid: base spread 10 / 16 / 24 bps, max skew 10 / 25, size 2 / 5 % of deposit, requote 1 / 3 bps, quote life 10 / 30 s, lead pull off / on
  = **96 configs (95 trials against base)**. `configs.txt`.
- 8 training windows of 6 h x ETH, BTC x warmups 15, 45 min = 3072 replays, honest paper profile, loss halt off. All complete, 0 failed,
  0 halted. Binary of commit cfdeeba.
- Objective: net bps of notional, marked to market, over both pairs. The drawdown is shown, not used as a penalty: every config loses
  steadily, so its drawdown equals its loss and a dollar penalty would only reward trading less. 16 configs with under 10 % of base
  notional are not ranked.
- Latencies are the EU values (160 ms to Binance). QUEUE step 4 repeats the finalists with the values measured from Japan.

## Training result
Chosen: **`s24_k25_n05_r1_l30_p`** = spread 24 bps, skew 25, size 5 %, requote 1 bps, life 30 s, lead pull on (1 bps).

| config | net bps | vs base (sd) | windows better | net $ / 48 h | notional $ |
|---|---:|---:|---:|---:|---:|
| chosen | -9.67 | +3.47 (0.00) | 8/8 | -1,442 | 1,492,046 |
| 2nd: s16_k25_n05_r1_l30_p | -9.69 | +3.45 (0.05) | 8/8 | -3,024 | 3,120,619 |
| s10_k25_n05_r1_l30_p (base + pull) | -9.94 | +3.20 (0.09) | 8/8 | -6,780 | 6,821,793 |
| base | -13.14 | - | - | -10,703 | 8,147,428 |

- No config has a positive net. The first ten are within 0.34 bps, so the order among them means little.
- Walk-forward (6 folds): +3.35 bps on average, better than base in 6 of 6. It picked the 2nd config in every fold.
- The lead pull does the work: +3.4 to +7.2 bps in all 39 pairs of configs that differ only in it. A wider spread without it is worse
  than base (-15.34 at 24 bps).

## Deflated Sharpe
Paired hourly Sharpe vs base 0.971 over 48 h; expected best of 95 trials by luck 1.458; **deflated Sharpe ratio 0.000 = not passed**.
Using only the 79 ranked configs for the spread of Sharpes gives the same answer (below 0.001). Caveat: the test reads the whole spread
between trials as luck, while here much of it is real (pull on / off), so it is harsh. It is still the test fixed in advance.

## Hold-out
Decided from data coverage only, before any hold-out replay existed (`windows_holdout.txt`):
- h08, 2026-12-08 03:30-07:30Z: as planned. One gap over 10 s (Coinbase BTC, 14.7 s).
- h12, 2026-12-12 09:00-13:00Z: the PC lost power, the last recorded book is 12:19:52Z. **End cut to 12:15Z for both configs**, start not moved.
  The host clock also stepped forward ~1.8 s in the first minutes of the window.

| window | chosen net bps | base net bps | delta (sd) |
|---|---:|---:|---:|
| h08 | -9.67 | -11.68 | +2.01 (0.00) |
| h12 (cut) | -4.41 | -13.19 | +8.78 (0.05) |
| both | **-9.11** | **-11.99** | **+2.89 (0.02)** |

Chosen -$60 on $65k notional, base -$552 on $460k. Better in both windows, and 7 of 8 hourly steps. h12 of the chosen config is only ~$7k
of notional per run pair, so +8.78 is weak evidence. In h08 both warmups start at the same first record (03:18Z) and are the same run:
sd 0.00 there is not a measure of stability.

## Hold-out with the latencies from Japan (2026-12-14, QUEUE step 4)
Same 2 configs, windows, pairs and warmups (16 runs), `PROFILE=japan` (Binance 160 -> 8 ms, Coinbase 100 -> 198, Kraken 120 -> 242, reaction to
order). Net bps = total PnL / total notional of the `summary.txt` files; the same sum over the EU runs gives the table above within 0.02 bps.

| window | chosen EU | chosen Japan | base EU | base Japan |
|---|---:|---:|---:|---:|
| h08 | -9.67 | -9.58 | -11.66 | -11.63 |
| h12 (cut) | -4.39 | -8.14 | -13.19 | -13.69 |
| both | **-9.10** | **-9.40** | **-11.98** | **-12.08** |

Verdict unchanged: nothing is adopted, the chosen config stays ahead by 2.7 bps and both lose. **This does not show that speed has no value:**
recorded books are 250 ms apart, so a Binance leg of 8 ms is below what this data resolves, and the slower Coinbase / Kraken legs are mixed in.
Not repeated: the training windows. Speed itself is measured by LAT-05 on the LAT-02 recording. h12 of the chosen config is only ~$8k of
notional per warmup, so its -3.8 bps is weak evidence.

Reproduce: the job lines of `sweep.sh` (`hon_<cfg>|MM_PAPER_PROFILE=honest ..|pair|from|to|warmup|label`) through
`PROFILE=japan BT_SCHEMA=public OUT_ROOT=research/s3_backtest/out/tune_holdout_japan xargs -P 3 -d '\n' -n1 bash research/latency/profiles/run.sh`.

## Where the gain comes from

| | fee paid, bps | net before fees, bps | notional on Coinbase + Kraken |
|---|---:|---:|---:|
| training, base | 11.74 | -1.40 | 18.9 % |
| training, chosen | 8.03 | -1.64 | 2.6 % |
| hold-out, base | 11.08 | -0.91 | 16.2 % |
| hold-out, chosen | 8.40 | -0.71 | 3.2 % |

Lower fees from the venue mix give 3.7 bps in training (more than the whole +3.5) and 2.7 of the +2.9 on the hold-out. Before fees the chosen quotes are no
better. The same effect needs no tuning: do not quote venues that charge 25-40 bps.

## Open
- Live A/B of at least 6 h (part of the task's check): **not done**. It needs a restart of `bot` / `bot-btc`, the owner's decision. With a
  config that loses 9 bps it has little value; recommendation: skip it and test on the new runtime.
- ~90 % of our Binance orders rest below the 20 recorded levels, where only a print through the price fills them (S3-F3).

Reproduce: `BT_BIN=backtest_parity WARMUPS="15 45" ./sweep.sh tune ../s3_tuning/configs.txt 8` in `research/s3_backtest`, then
`BT_BIN=backtest_parity BT_SCHEMA=public WINDOWS_FILE=../s3_tuning/windows_holdout.txt WARMUPS="15 45" ./sweep.sh tune_holdout
../s3_tuning/configs_holdout.txt 3`, then `python research/s3_tuning/tune.py tune hon`.
The hold-out data is only in the main tables and expires after 30 days (h08 around 2027-01-07).
