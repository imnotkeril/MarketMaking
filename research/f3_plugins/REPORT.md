# F3-21: grid, cvd_div and pairs over the recorded days

## Rules, fixed before the first run

- Instances: `config/strategies/{grid-sol,cvd-btc,pairs-eth-btc}.yaml` as committed. One parameter set each. No tuning, no profit gate.
- Data: `pf_*`, Binance USD-M. One run per segment of `segments.txt`, each with a fresh 10,000 USD. A position open at the end of a
  segment is marked, not closed.
- `pairs` gets 480 min of warmup with muted orders inside the segment; segments without 1 h left after it are skipped for it.
  `grid` and `cvd_div` start cold, as on the live host.
- Fee tier: the committed tier is `retail`, so "chosen" and "retail" are the same number. The same fills at vip3 are given for scale
  only (needs 50M USD of volume in 30 days).
- Buy-and-hold next to the grid: 3,300 USD of SOL (the inventory cap of the grid) bought at the first ask of every segment and sold at
  the last bid, retail taker fee both ways, without funding.
- Uncertainty: standard error of the total from hourly P&L (sd x sqrt(hours)). The smallest true result the sample could show with 80 %
  power at 5 % is 2.8 standard errors.
- Markouts: 5, 30 and 300 s after every fill against the recorded book mid, positive = the price went our way, weighted by notional.
