# S6-ARB live arbitrage monitor - first findings (2026-12-06)

Run: `docker compose --project-directory . -f deploy/docker-compose.arb.yml -p mm-arb --env-file <main .env> up -d --build`
(own TimescaleDB 127.0.0.1:5440, `arb-bot` 127.0.0.1:8083; main `marketmaking-*` stack untouched).
Public data only, no keys, no orders. Dashboard page `/arbitrage`.

Setup: Binance / Coinbase / Kraken books for BTC/ETH/SOL-USDT (+ Binance ETHBTC for the triangle), 50 ms tick,
size $10k walked through depth, retail taker fees 7.5 / 50 / 80 bps (Binance base, Coinbase EU entry, Kraken Pro tier 1),
latency haircut 0.5 bps + 1 sigma (EWMA mid variance) over 150 ms. Funding/basis from Binance / Bybit / OKX every 30 s.

## Observed (two short runs, ~minutes each - indicative, not statistics)

| Item | Result |
|---|---|
| Cross-venue, retail fees | net -63 .. -164 bps on all 18 routes; **0 % of ticks positive** |
| Cross-venue, gross (before fees) | -0.6 .. -32 bps typical; best routes Kraken<->Binance near 0 |
| Cross-venue, zero-fee what-if | > 0 on 0.1-0.3 % of ticks (Kraken<->Binance, Binance<->Kraken SOL), best +0.2..+0.55 bps |
| Triangular Binance (3 x 7.5 bps) | net -23 / -29 bps; zero-fee: one direction > 0 on ~20 % of ticks, best +2.5 bps |
| Would-trades retail | 0 (never crossed) |
| Would-trades zero-fee (> 0.5 bps) | 13 in ~2 min, 12 still positive after 150 ms re-price, +$17 hypothetical, decay 0.38 bps |
| Funding 30 d APR | 0.3 - 5.1 % (BTC/ETH/SOL, three venues) |
| Spot-perp carry net of 25 bps round trip over 30 d | -2 .. +1.5 % APR |

## Conclusions

1. Retail taker cross-exchange arbitrage on majors is closed: fees (57-130 bps per pair) are 10-100x the gross gap.
   Same verdict as `research/s4_arbitrage/REPORT.md`, now on live books with depth.
2. What is left exists only at ~zero fees (VIP / maker legs / rebates) and is sub-bp; the triangle at zero fee is the
   only recurring positive signal, still under 3 bps - capacity at $10k is a few $ per hour at best.
3. Spot-perp carry is the only path with a positive number after costs today, and only on some coin/venue pairs and
   only ~1-1.5 % APR - not worth capital vs risk-free.
4. Use the monitor as a regime alarm: a route turning retail-positive or funding spiking is the event to watch.

Follow-ups (not in this sprint): longer run + daily report from `arb_route_minute`; maker-leg variant (post on the slow
venue, take on the fast one); VIP-tier fee presets.
