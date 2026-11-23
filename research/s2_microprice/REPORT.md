# S2-T03 research: microprice and OFI as fair value (Binance lead venue)

Reproduce: `bash research/s2_microprice/export.sh` (repo root, read-only COPY of top-5 book levels into `data/`), then `research/s2_microprice/.venv/Scripts/python.exe research/s2_microprice/analyze.py`. Deterministic. Full tables (incl. `imb`, venue gaps): `results.json`; `show.py` prints them.

## Data and assumptions
- Table `md_book`, exchange `ts`, 2026-11-23 01:16 - 12:42 UTC (~11.4 h, one day).
- Rows: Binance ETH 125,304 / BTC 124,785; Coinbase ETH 121,240 / BTC 120,532; Kraken ETH 118,986 / BTC 112,912. `md_trades` not used (OFI is book-based).
- 250 ms grid, value at t = last snapshot at or before t: 164,774 ETH rows, 164,139 BTC rows.
- Split by time: first 70 % train / last 30 % test (train ends 09:16:49 UTC ETH, 09:14:58 UTC BTC).
- No look-ahead: features use snapshots up to t and trailing windows only. Target `(mid(t+h) - mid(t)) / mid(t) * 1e4` bps, h = 1 s (4 steps) or 5 s (20 steps).
- Overlapping targets are autocorrelated: no p-values reported.
- Binance spread is one tick on both pairs (median half-spread 0.029 bps ETH, 0.0008 bps BTC).
- Signal study only: no fees, no fill simulation. Cross-venue targets mix exchange clocks (skew unknown).

## Definitions (the engine must match)
- `mid = (bid1 + ask1) / 2`
- `micro = (bid1*ask_qty1 + ask1*bid_qty1) / (bid_qty1 + ask_qty1)`, sizes in base asset; `mp_bps = (micro - mid) / mid * 1e4`
- `micro5`: B, A = summed bid / ask qty over levels 1-5; bv, av = size-weighted average bid / ask price over levels 1-5; `micro5 = (bv*A + av*B) / (A + B)`
- OFI per snapshot (Cont-Kukanov-Stoikov, best level, base units, `*0` = previous snapshot): `e = [bp>=bp0]*bq - [bp<=bp0]*bq0 - [ap<=ap0]*aq + [ap>=ap0]*aq0`; `OFI_1s(t)` = sum of `e` over snapshots with ts in (t-1 s, t]
- `depth_ref(t)` = trailing 60 s mean of `(bid_qty1 + ask_qty1) / 2` on the 250 ms grid, needs >= 30 s of history
- `ofi_norm = OFI_1s / depth_ref` (dimensionless, units of average one-side touch depth); std 2.58 ETH / 2.38 BTC; p99 |ofi_norm| 8.9 / 8.2
- `shift_bps = ofi_alpha_bps * clip(ofi_norm, -3, 3)`, `fair = mid * (1 + shift_bps / 1e4)`

## IC vs next Binance mid change (Spearman / Pearson)

| pair | feature | 1s train | 1s test | 5s train | 5s test |
|---|---|---|---|---|---|
| ETH | mp | .478/.298 | .449/.409 | .314/.225 | .372/.387 |
| ETH | mp5 | .434/.277 | .441/.365 | .280/.174 | .375/.315 |
| ETH | ofi_norm | .337/.229 | .327/.307 | .205/.164 | .240/.273 |
| BTC | mp | .480/.009 | .360/.153 | .326/.007 | .226/.119 |
| BTC | mp5 | .362/.178 | .230/.167 | .246/.123 | .123/.102 |
| BTC | ofi_norm | .353/.236 | .310/.242 | .231/.184 | .234/.228 |

Cross-venue (test):
- ETH next Coinbase mid: ofi_norm .160/.224 (1 s), .204/.275 (5 s); mp .157/.231 (1 s), .236/.343 (5 s).
- BTC next Coinbase mid: ofi_norm .250/.257 (1 s), .236/.248 (5 s).
- Kraken weaker: ETH ofi_norm .083/.130 (1 s), .064/.115 (5 s); BTC ofi_norm .213/.245 (1 s), .127/.169 (5 s).

The large mp Spearman comes from the tick-quantised mid (`imb` has the identical Spearman: same ranking). BTC mp Pearson ~0: the shift is ~0.0007 bps and outlier-dominated.

## Fits (through origin, bps)

| pair | horizon | model | beta (train) | R2 train | R2 test |
|---|---|---|---|---|---|
| ETH | 1s | ofi_norm clipped ±3 | 0.117 | 5.4% | 9.3% |
| ETH | 5s | ofi_norm clipped ±3 | 0.220 | 2.8% | 7.3% |
| BTC | 1s | ofi_norm clipped ±3 | 0.111 | 5.8% | 6.2% |
| BTC | 5s | ofi_norm clipped ±3 | 0.225 | 3.7% | 5.1% |
| ETH | 1s | mp_bps | 12.6 | 8.9% | 8.6% (2.6% with beta = 1) |
| BTC | 1s | mp_bps | 0.79 | 0.01% | 0.04% |
| ETH | 1s | mp + ofi joint | 10.6 / 0.038 | | 11.4% |
| BTC | 1s | mp + ofi joint | -0.05 / 0.111 | | 6.2% |

- OFI beta stable over 4 consecutive blocks: ETH 1 s 0.132 / 0.106 / 0.108 / 0.129; BTC 1 s 0.121 / 0.101 / 0.108 / 0.109; ETH 5 s 0.23 / 0.21 / 0.23 / 0.33; BTC 5 s 0.23 / 0.22 / 0.23 / 0.35.
- Binance OFI also predicts the Coinbase mid: 1 s beta 0.130 ETH / 0.114 BTC, test R2 4.8 % / 6.3 %.
- 5 s test deciles: lowest ofi_norm group (mean -1.9) followed by ~-0.55 bps ETH / -0.50 bps BTC; highest (+1.5 to +1.7) by +0.29 bps both. Monotone, flat in the middle.
- Microprice shift is bounded by one tick: mean |mp| 0.017 bps ETH, 0.0007 bps BTC - negligible against `base_spread_bps` 10 and `requote_threshold_bps` 1. On BTC no edge beyond OFI.

## Recommendation
- `quoting.fair_value`: keep default `mid`; offer `microprice` (touch definition above) as an option for the A/B.
- `quoting.ofi_alpha_bps`: 0.10 (just under the 1 s fits of 0.11-0.12); 5 s beta ~0.22 but quotes refresh faster. Default 0 until an A/B shows net gain.
- Clamp: clip `ofi_norm` to ±3 (max |shift| 0.3 bps at alpha 0.10) plus a hard cap |shift| <= 0.5 bps.
- A ±0.3 bps shift alone never triggers a requote (threshold 1 bps); it only matters when a requote happens for other reasons or the threshold is lowered.
- Warm-up: shift 0 until `depth_ref` has 30 s of history.

## Caveats
- One 11.4 h day, one regime; the two pairs are strongly correlated (not independent evidence).
- Test R2 > train R2 for several fits: later period more active; regime-dependent estimate.
- Small effect: R2 5-9 % for the lead venue's own 1 s move, predicted magnitude 0.1-0.7 bps - small against fees and adverse selection. Does not show profit.
- Uses exchange `ts`; `recv_ts` latency not modelled. Usable live only if feed latency << 1 s; the engine must compute OFI from the same top-of-book stream with the same trailing windows.
- Binance-minus-Kraken mid gap has negative IC (-0.18 to -0.30) vs the Binance move: Kraken quote noise or clock skew; not used.
