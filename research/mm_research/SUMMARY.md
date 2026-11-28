# MM / quant research - summary (2026-11-28)

Four independent tracks, same brief (`BRIEF.md`): web (`web.md`), YouTube/talks (`youtube.md`), GitHub (`github.md`), owner's local notes (`local_files.md`). This page is the merge; details and sources are in each report.

## Verdict
Touch-quoting BTC/ETH spot on Binance / Coinbase / Kraken at retail fees and home latency is structurally unprofitable for a small operator. All three external tracks reached this independently; the owner's notes hold methods but no evidence against it.

- Evidence: a 9,983 coin-day study puts a back-of-queue touch quoter at -0.4..-0.8 bp/fill at 10 s **before fees** (web). The best public calibrated backtests (hftbacktest) make +0.2..1.4 bps/trade only with a +0.5 bps maker rebate retail does not get (github, youtube). Wintermute's CEO and Hyperliquid's founder say a small touch quoter on majors has practically no chance (youtube). Our -1..-1.5 bps/fill matches the literature: it is not a bug.
- Where small makers do earn: third-party money - Polymarket liquidity rewards, liquidity-mining campaigns, rebates or zero-fee pairs on small venues, large-tick / long-tail books. Not a better fair value on majors (all tracks).
- Why our ten tweaks stayed inside noise: short-horizon signals are real but tiny (OFI out-of-sample R^2 0.1-1 %); the lead venue is the Binance perp, and its lead fades under 100 ms, below our home latency (web, github). Our best +0.29 bps after > 10 variants vs a 0.3 bps floor is what noise produces (deflated Sharpe logic, youtube).
- Avellaneda-Stoikov / GLFT manage inventory, not adverse selection: calibrated, they quote deeper and fill less, cutting the loss per fill but not flipping its sign (web, github).

## Our paper P&L is optimistic - three concrete gaps
1. **Fees (config bug, verified)**: `config/config.yaml` paper.fees = Binance 0.0 / Coinbase 0.40 / Kraken 1.60 **bps** maker. Published retail maker fees are about Binance 7.5-10 bps (0 only on some promo pairs - check), Coinbase ~40 bps, Kraken ~16-25 bps. Percent values look entered as bps. At real fees the bot is ~ -10 bps/fill or worse.
2. **Queue**: we assume first in queue; hftbacktest and NautilusTrader put a new order behind all displayed size. Front of queue is worth ~0.8 bp/fill (web) - about the half-spread (youtube).
3. **Latency**: in hftbacktest's tutorials the latency assumption alone flips GLFT's sign (Sharpe -0.20 vs +1.54) (github).
Also from local notes: Kraken allows ~60 orders/min; a 500 ms two-sided requote is ~4x that (check before anything live).

## Recommendation (merged, ordered)
1. **Make paper honest** (small, high value): real retail fees per venue, queue-aware fills with the hftbacktest queue model (S3-B02), latency. Re-run the backtest: this gives the true baseline.
2. **Stop touch-quoting majors.** Keep the MM engine as an asset; only quote where expected markout < half-spread minus fees (a per-venue fee/markout gate).
3. **Pick a market where a third party pays**, paper-test it on the same engine: (a) Polymarket liquidity-rewards maker (reachable with ~$10k; profits reported are self-reported), (b) long-tail / large-tick books (Tardis free sample days for data).
4. **Non-MM track: funding/basis carry** (spot vs perp). Best-documented retail-scale edge (Sharpe ~1.8 2020-24), decayed to ~T-bill level by 2026, spikes with leverage. Prototype on recorded/public data.
5. **Validation protocol for everything**: walk-forward, deflated Sharpe, t-stat > 3, cost sweep. Do NOT reuse the owner's reference validation code as is: its permutation test, DSR formula and regime cut-offs are buggy (local_files).
6. Only if majors still look alive after step 1: GLFT quoted wider than the touch, A/k/sigma fitted walk-forward (S3-T01 + S3-B04), Hummingbot-style kappa fit and refresh tolerance.

## Reusable pieces (github)
hftbacktest queue + latency models, GLFT closed form, Hummingbot kappa fit / refresh tolerance, freqtrade lookahead check. No framework is worth adopting whole; our Rust engine + recorder + backtest stay.

## Open gaps
Binance zero-maker eligibility below VIP volume; Polymarket reward size (sources conflict); 2026 funding levels; no public spot markouts for Coinbase/Kraken; VIP thresholds from talks.
