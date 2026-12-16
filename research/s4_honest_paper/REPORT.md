# S4-H01 Honest paper: real fees, queue position, latency

Date 2026-12-06. Paper only. Code: `crates/shared_core/src/venues/paper.rs` (queue model, market-data
latency), `crates/bot_core/src/config.rs` (`paper.*`, env overrides), `config/config.yaml` (honest default).
Grid: `sweep.sh run`, tables: `python agg.py` (full output in `backtest_tables.md`), dashboard: `python publish.py`.

## Correction (S3-F4, 2026-12-12): read [../s3_backtest/RECHECK.md](../s3_backtest/RECHECK.md) first

The backtest tables and points 1-5 under "What we learned" came from a venue model with three faults: latency added up per
command, an unknown queue counted as empty, and runs stopped at the -$300 daily loss. Corrected, 8 windows x 3 warmups, marked
to market, ETH / BTC (sd over warmups <= 0.1 bps):

| config | net bps ETH | net bps BTC | vs honest ETH | vs honest BTC |
|---|---:|---:|---:|---:|
| honest | -12.16 | -13.02 | - | - |
| honest, no fees | -1.45 | -1.15 | +10.71 | +11.87 |
| honest, 10+10 ms | -12.04 | -12.85 | +0.12 | +0.17 |
| honest, 150+150 ms | -12.64 | -13.55 | -0.48 | -0.53 |
| optimistic | -1.69 | -1.47 | +10.47 | +11.55 |
| optimistic + real fees | -12.04 | -12.37 | +0.12 | +0.65 |
| optimistic + queue | -1.51 | -1.30 | +10.65 | +11.72 |
| optimistic + latency | -1.85 | -1.50 | +10.32 | +11.52 |

- Still true: fees are almost the whole loss, and the queue hardly matters for quotes far behind the touch (it cuts the number
  of fills about 5x, not the result per dollar).
- Corrected: the honest baseline is **-12.2 / -13.0 bps and -$627 / -$713 per 6 h**, not -16 / -15 and -$180..190.
- Withdrawn: "latency halves the fill count and doubles edge and adverse selection" (point 3). That was the serial latency.
- Withdrawn as evidence: "live confirms the backtest". Live ran on the same faulty paper venue and stopped at the same limits.
- Latencies are for an EU host; from Japan Binance is a few ms (docs/LATENCY_PLAN.md D2). The 10+10 ms row shows how little that moves.

## What changed

| part | optimistic (S2, `MM_PAPER_PROFILE=optimistic`) | honest (default now) |
|---|---|---|
| maker fee, bps | Binance 0 / Coinbase 0.40 / Kraken 1.60 (percent typed as bps) | 7.5 / 25 / 40 |
| fill model | first in queue: any print at or through our price fills us | joins the back of the displayed size at its price (`fill_model: queue`) |
| post-only cross check | at send | at send and again on arrival |
| latency, ms (order one-way + market data one-way) | 5 / 12 / 20 + 0 | 80+80 / 50+50 / 60+60 |

Fees (public pages, 2026-12-06, lowest retail tier, BTC/ETH-USDT):
* Binance regular user 10 / 10 bps maker / taker, 7.5 / 7.5 with the BNB discount (used). Zero maker exists only as
  promotions on stablecoin pairs (FDUSD, BFUSD, EUR/USDC); BTC/USDT and ETH/USDT pay the standard fee, so a small
  account is **not** zero-maker eligible on our pairs.
* Coinbase Advanced, new schedule from 2026-09-16: entry tier US 50 / 90, EU-UK 25 / 50 (used), international 9 / 10.
* Kraken Pro, tier 1 ($0+): 40 / 80 (raised in 2026 from 25 / 40); tier 3 ($10k+ 30-day volume) 22 / 38.

Queue model (hftbacktest "risk-averse"): on arrival the order's `queue_ahead` = displayed size at its price on the
latest book (0 at a new, better price; unknown deeper than the shown depth = 0). A print at our price first eats
`queue_ahead`, the rest fills us; a print through our price means the level is gone, so we fill in full. A book that
shows less size at our level than `queue_ahead` moves us up (cancels ahead); a growing level never pushes us back.

Latency: the paper venue sees the same (delayed) data as the engine, so a decision made on data `md` ms old reaches the
venue `md + order` ms after the event it reacted to. The venue adds `market_data_ms` to every placement and cancel:
same arrival times as delaying the feed. Home pings to the venues hit CDN edges (~10 ms), so the matching-engine
distances are estimates (Tokyo / US-East / EU) and are swept below (`honest_lat20`, `honest_lat300`).

Unit tests: queue depletion and partial fill, trade-through, cancels ahead (and no push-back), first at a new level,
post-only reject on arrival, level lookup, overrides. Live behaviour of the optimistic profile is unchanged
(parity d26a ETH w30: -1.313 bps, same as the S3-B01 parity run; fill count 4,891 vs 4,939, scheduling noise).

## Backtest baseline (5 windows x 3 warmups x ETH/BTC, 240 runs)

Mean over windows of the warmup-mean. `opt_*` = optimistic with one honest part switched on.

| config | symbol | fills / 6 h | notional $ | edge bps | adverse bps | markout 5 s | **net bps** | net $ / 6 h |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| optimistic | ETH | 7,308 | 248,653 | 2.00 | -3.60 | -1.60 | **-1.76** | -57 |
| opt_fees | ETH | 4,503 | 148,339 | 1.94 | -3.74 | -1.79 | -13.16 | -196 |
| opt_queue | ETH | 1,675 | 333,849 | 1.91 | -3.30 | -1.39 | -1.62 | -66 |
| opt_latency | ETH | 3,719 | 127,928 | 4.41 | -6.24 | -1.83 | -2.80 | -43 |
| honest_nofee | ETH | 793 | 151,764 | 4.35 | -5.95 | -1.60 | -1.80 | -32 |
| **honest** | ETH | 689 | 121,658 | 4.52 | -6.41 | -1.89 | **-16.02** | -190 |
| optimistic | BTC | 6,754 | 213,254 | 2.23 | -3.54 | -1.32 | **-1.39** | -38 |
| opt_fees | BTC | 3,638 | 122,976 | 2.36 | -3.69 | -1.33 | -12.22 | -158 |
| opt_queue | BTC | 778 | 270,602 | 2.24 | -3.44 | -1.21 | -1.37 | -45 |
| opt_latency | BTC | 3,786 | 122,725 | 4.43 | -5.94 | -1.51 | -1.57 | -21 |
| honest_nofee | BTC | 500 | 144,202 | 4.16 | -5.55 | -1.38 | -1.28 | -20 |
| **honest** | BTC | 438 | 116,171 | 4.20 | -5.69 | -1.49 | **-14.99** | -178 |

Latency sensitivity (honest): ETH -13.6 (10+10 ms) / -16.0 (default) / -17.2 bps (150+150 ms); BTC -13.5 / -15.0 / -16.8.

Per venue, honest (fills-weighted): ETH Binance -11.0, Coinbase -28.1, Kraken -56.2 bps; BTC Binance -8.6,
Coinbase -28.3, Kraken -42.4 bps. Without fees the three venues are -0.5 .. -9 bps.

## What we learned

1. **Fees are the whole story.** Honest P&L is ~ -15 bps per fill on both symbols vs -1.4 .. -1.8 optimistic. Remove
   the fees from the honest run (`honest_nofee`) and it is back to -1.3 .. -1.8 bps: queue and latency together move the
   per-fill result by less than 0.5 bps. To break even the bot needs a maker fee of about **-1.5 to -2 bps (a rebate)**,
   i.e. a VIP / market-maker programme tier, not a retail account. The best retail fee (Binance 7.5 bps) alone is
   4-5x the gross loss.
2. **The queue barely matters for this strategy, because it does not quote at the touch.** Edge at the fill is ~2 bps
   from mid while the Binance spread is ~0.03 bps (1 tick): our quotes rest ~60 ticks behind the touch and fill only
   when a sweep runs through them. There is usually no displayed size at our price, so `queue_ahead` is ~0 and the queue
   model mostly converts many partial optimistic fills into fewer full ones (ETH fills -77 %, notional +34 %). The ~0.8 bp
   "front-of-queue" value in the literature belongs to touch quoters.
3. **Latency changes which fills we get, not the sign.** 160 ms effective latency halves the fill count and doubles both
   edge (+2.4 bps) and adverse selection (-2.6 bps): stale quotes are hit by moves we have not seen yet. Net per fill moves
   by -0.2 .. -1.0 bps.
4. **The risk layer works as a fee brake.** With real fees the daily loss limit ($300 = 3 % of $10k) stops trading after
   ~1 h in the busiest window (d23b, 23 Nov 13:30Z), which is why `opt_fees` shows 54-62 % of the fills.
5. The honest baseline for every later experiment is **ETH -16.0 / BTC -15.0 bps per fill, -$180..190 per 6 h**.
   A strategy change worth testing must move this by more than the fee, or reach a market where a third party pays
   (modules S4-L01 long-tail, S4-P01 Polymarket rewards).

## Live paper (honest controls vs optimistic variants)

Window **2026-12-05 19:00-22:34Z (3.6 h)**, same live Binance / Coinbase / Kraken data for both sides:
controls `bot` (ETH) / `bot-btc` (BTC) run the honest profile, `eth-o` / `btc-o` on the A/B stand run
`MM_PAPER_PROFILE=optimistic`. `bash scripts/ab_variants.sh report 2026-12-05T19:00:00Z 2026-12-05T22:34:00Z`.

| profile | sym | fills | notional $ | edge bps | adverse bps | markout 5 s bps | net bps / fill | net $ |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| **honest** | ETH | 530 | 121,496 | 6.90 | -10.15 | -3.24 | **-14.60** | -177 |
| optimistic | ETH | 6,114 | 260,019 | 2.57 | -5.29 | -2.72 | -3.06 | -79 |
| **honest** | BTC | 584 | 165,761 | 7.73 | -10.60 | -2.87 | **-16.60** | -275 |
| optimistic | BTC | 7,667 | 329,236 | 3.25 | -4.61 | -1.37 | -1.20 | -40 |

Live confirms the backtest: honest -14.6 / -16.6 bps per fill (backtest -16.0 / -15.0), optimistic -3.1 / -1.2
(backtest -1.8 / -1.4). The optimistic paper fills 11-13x more often and reports a loss 3-7x smaller per hour; the
honest controls lose ~$50-75/h each at $10k. Live edge and adverse selection are both larger than in the backtest
(the live evening was more active than the backtest windows); their difference is the same ~-3 bps before fees.
The optimistic variants were stopped after this run (`docker compose --project-directory . -f deploy/docker-compose.ab.yml stop eth-o btc-o`);
the honest profile is the only paper baseline from now on.
