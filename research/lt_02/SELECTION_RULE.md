# LT-02 pair selection rule (pre-registered 2026-12-22, before any ranking was computed)

Frozen in git before `select.py` ranked anything. Seen before writing it: only the coverage of `scr_samples`
(MEXC: 703 symbols, 6,008 windows, 2026-12-06 .. 2026-12-22) and the field list of MEXC `/api/v3/exchangeInfo`.
No per-coin number (spread, volume, markout) was looked at. Any later change to this file is listed in REPORT.md
under "Deviations" with the reason, and the ranking is reported both ways.

## Data
- Screener windows: `scr_samples`, `venue = 'mexc'`, quote `USDT`, `ts` in `[2026-12-06 00:00Z, 2026-12-22 00:00Z)`,
  `trades_lost = false`. This is the selection period. The replay later runs on `mdx_*` data recorded after the
  recorder restart (2026-12-22 onwards), so the test period does not overlap the selection period.
- Venue metadata: one snapshot of public `GET https://api.mexc.com/api/v3/exchangeInfo` (market data only), saved
  trimmed to the shortlisted pairs in `research/lt_02/exchange_info.json`.
- Latest 24 h volume: `scr_coins.vol_24h_usd` (venue ticker, refreshed by the screener).

## Per-coin aggregates (over the coin's windows in the selection period)
- `W` windows, `D` distinct UTC days, `S` = sum of `window_s`.
- `spread` = median over windows of `spread_med_bps`; `tick` = median `tick_bps`; `depth50` = median `depth50_usd`.
- `sigma10` = median over windows of `vol_1h_bps` / sqrt(360) (mid volatility on the screener's 10 s grid, per 10 s).
- `trades_h` = sum `n_trades` / `S` x 3600; `vol_day` = sum `volume_usd` / `S` x 86400.
- `fills` = sum `n_fills`; `rs30` = sum `rs30_sum` / sum `w30` (pooled 30 s realized spread of the screener's
  simulated $-quote at the touch, before fees; MEXC maker fee is 0 so it is also net).

## Filters (all must hold)
1. Coverage: `W >= 4`, `D >= 3`, `S >= 2400` s.
2. Volume: `vol_day` in [$50k, $5M] **and** `scr_coins.vol_24h_usd` in [$50k, $5M].
3. Activity: `trades_h >= 60` (at least one print a minute on average).
4. Spread: `spread` in [10, 200] bps (wider than majors, not a dead book).
5. Price grid: `tick <= spread / 2` (spread at least two ticks, so a quote can be placed inside or at the touch).
6. Depth: `depth50 >= $1,000` (a $100-$1,000 quote does not dominate the book).
7. Venue status (exchangeInfo): `status = "1"`, `isSpotTradingAllowed = true`, `st = false` (MEXC "ST" risk flag,
   which precedes delistings), `makerCommission = 0`, `LIMIT_MAKER` among `orderTypes`.
8. Not a major or a peg: base not in {BTC, ETH} (already recorded), not a stablecoin / fiat / gold peg
   (USDC, FDUSD, TUSD, USDE, USD1, DAI, PYUSD, EUR, EURC, XAUT, PAXG), not a leveraged token (base ending in
   `3L`, `3S`, `5L`, `5S`, `UP`, `DOWN`).
9. Toxicity guard: if `fills >= 30`, `rs30 >= 0` bps (the screener's plain touch quote did not lose before fees).
   Coins with fewer fills are kept (unknown, not excluded).
10. No delisting notice: none of the MEXC announcements of the last 60 days (public page
    <https://www.mexc.com/support/sections/360000547811>, "Delisting" section) names the base asset. Checked for the
    top 15 of the ranking only (the 10 picks + 5 reserves), by hand, with the date of the check in REPORT.md.

## Ranking and size
- Score `R = spread / sigma10` (spread paid per 10 s of volatility; higher = the quote is wide relative to how far
  the mid moves while an order rests). Rank descending; ties by higher `trades_h`.
- Take the top **10** that pass filter 10. If fewer than 8 pass filters 1-9, relax filter 3 to `trades_h >= 30`
  (only this one, once) and say so.
- Recorder list = the 10 picks + BTCUSDT + ETHUSDT = 12 symbols = 24 of the 30 subscriptions of one MEXC socket.
