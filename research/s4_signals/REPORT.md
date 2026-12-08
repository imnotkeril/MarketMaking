# S4-S01 - Signal analytics (IC / R^2 / hit / capture)

Data: recorded L2 books + trades 2026-11-23 .. 2026-11-28 (5 days), ETH/USDT and BTC/USDT on Binance, Coinbase, Kraken.
Tool: `research/s4_signals/signal_ic.py` (250 ms grid; target = forward mid return in bps at 0.5 / 1 / 5 / 30 s;
in-sample = first 70 %, out-of-sample = last 30 %; IC = Pearson, rank IC = Spearman; R^2 OOS of a 1-feature OLS fitted
in-sample; hit = sign agreement on non-zero moves; capture = mean of sign(forecast) x move, i.e. the gross bps a
zero-cost trader would earn per signal). Full tables: `out/ic_summary.md` (re-run ~10 min); dashboard: Research page,
kind `signal_ic` (heatmap per venue x symbol).

Signals: `imb_l1` / `imb_l5` (book imbalance), `micro_bps` (microprice - mid), `ofi_1s` / `ofi_5s` (order-flow
imbalance), `cvd_1s/5s/30s` (signed trade volume), `large_5s` (p99 prints), `lead_ret_1s` / `lead_gap_bps`
(Binance mid return / gap to the local mid; non-Binance venues only), `combined` (OLS of all, fitted in-sample).

## Key OOS numbers (combined signal)

| symbol | venue | IC 0.5s | IC 1s | IC 5s | IC 30s | R^2 1s | hit 1s | capture 1s bps | capture 5s bps | capture 30s bps | mean abs move 5s bps |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| ETH | binance | 0.255 | 0.256 | 0.196 | 0.083 | 5.9 % | 79 % | 0.19 | 0.39 | 0.43 | 1.27 |
| ETH | coinbase | 0.350 | 0.351 | 0.226 | 0.088 | 11.7 % | 60 % | 0.13 | 0.32 | 0.56 | 1.08 |
| ETH | kraken | 0.415 | 0.333 | 0.140 | 0.062 | 11.1 % | 59 % | 0.19 | 0.20 | 0.22 | 1.47 |
| BTC | binance | 0.240 | 0.246 | 0.208 | 0.094 | 5.2 % | 81 % | 0.15 | 0.34 | 0.38 | 1.02 |
| BTC | coinbase | 0.345 | 0.317 | 0.188 | 0.083 | 9.6 % | 61 % | 0.12 | 0.25 | 0.29 | 1.10 |
| BTC | kraken | 0.416 | 0.320 | 0.133 | 0.053 | 9.9 % | 59 % | 0.12 | 0.14 | 0.16 | 1.17 |

All shown values are above the noise band `2 / sqrt(n_eff)` (n_eff = OOS rows x 0.25 s / horizon).

## What the signals say

1. **Binance's own book predicts Binance.** `imb_l1`, `imb_l5`, `micro_bps` all have OOS IC ~0.22-0.24 at 0.5-1 s and
   ~0.2 at 5 s; hit rate on non-zero moves is 80-85 % at 0.5 s. Order-flow (`ofi_1s` 0.18, `cvd_1s` 0.14-0.17) is
   second. Trade-size signals (`large_5s`, `cvd_30s`) are noise. BTC `micro_bps` is weak (0.04) because the BTC tick is
   1/10 000 of price: the microprice barely leaves the mid, while plain imbalance still works.
2. **On Coinbase and Kraken the local book is almost useless (IC < 0.08); the Binance lead is the signal.**
   `lead_ret_1s` has IC 0.30-0.35 at 0.5-1 s on both slower venues; with it `combined` reaches R^2 OOS 10-17 % at
   0.5 s. Price discovery happens on Binance and the others follow within ~1 s. This matches the S2/S3 finding that
   Coinbase/Kraken quotes are picked off when Binance moves.
3. **Predictability decays fast.** IC halves from 1 s to 5 s on Kraken and is ~0.05-0.09 at 30 s everywhere; R^2 OOS
   at 30 s is < 1 % (often negative). Kraken R^2 turns negative already at 5 s: the in-sample fit over-reacts.
4. **The moves are tiny.** Mean |move| is 0.15-0.4 bps at 0.5-1 s and ~1-1.5 bps at 5 s - about one tick. The high
   hit rates at 0.5 s mostly come from predicting the next one-tick move.

## Economics: can the signal pay for itself?

Gross capture of a perfect zero-cost trader following the `combined` sign is 0.1-0.2 bps at 1 s and 0.2-0.56 bps at
5-30 s. Costs we would pay at retail:

| use | cost per trade (bps) | best capture (bps) | verdict |
|---|---:|---:|---|
| directional taker round trip on Binance (2 x 10 bps, 7.5 with BNB) | 15-20 + half-spread | 0.43 (30 s) | -97 %: impossible |
| taker on Coinbase / Kraken (60 / 40 bps) | 80-120 | 0.56 | impossible |
| MM skew / pull: avoid toxic fills (S3-E02/E03, backtest) | 7.5 bps maker per fill | +0.29 ETH / +0.15 BTC per fill | real but ~25x smaller than the fee |

So the signals are statistically strong and economically tiny at retail size and fees. They explain *who* gets
picked off (our slower-venue quotes when Binance moves) but cannot turn a fee-dominated P&L positive. They become
worth something only when costs are ~0: VIP maker rebates, or venues where the spread is many bps wide (long-tail
coins, prediction markets) so a 0.3-1 bps edge in quote placement is a meaningful share of the spread.

## Next ideas

- Re-run on long-tail Gate.io data (S4-L01): wider spreads, same features; does IC hold where ticks are 10-50 bps?
- Regime split (volatility / time of day) and per-signal decay curves on the dashboard (IC vs horizon line).
- Use `lead_ret_1s` as a cancel trigger on Coinbase/Kraken quotes in a fee-free paper run to measure the pure
  adverse-selection saving separately from fees.
