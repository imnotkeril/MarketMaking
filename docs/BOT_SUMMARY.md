# MM Bot - summary (paused 2026-11-28)

One page with everything about the bot: what it is, what works, every strategy experiment and its result, what is open, how to restart. Details live in the linked docs.

## Status
- **Paused** on 2026-11-28 by the owner, to do research on market making and quant trading first. All containers are stopped (`docker compose stop`, `docker compose -f docker-compose.ab.yml stop`); volumes and data are kept.
- Code: branch `develop`, pushed. PR #7 (develop -> main) is open, the owner merges.
- Paper only. There are no exchange keys and no live venue clients.

## What the bot is
Rust market maker that quotes ETH/USDT and BTC/USDT on Binance, Coinbase and Kraken from public market data, with simulated (paper) fills. Next.js trading terminal on top.

- Pipeline: 3 WS feeds -> signals (CumDelta, OFI, momentum, vol accel, large prints) -> regime (rule-based) -> quoting (spread x regime, inventory skew, sizer, 500 ms cycle) -> risk (position incl. resting orders, reduce-only, price collar, order rate, daily loss / drawdown kill, persisted kill) -> router -> paper venues -> P&L, markouts, attribution.
- Storage: TimescaleDB (fills, quotes, signals, P&L, markouts, recorded books and trades since 2026-11-23), Redis.
- Dashboard (:3300): pages Live, Analytics, Microstructure, P&L, Replay, Health, Audit, Config - all with real data.
- Research tools: backtest `research/s3_backtest/run.sh` (replays recorded data through the live engine, 6 h in ~10 s), multi-variant paper A/B stand `docker-compose.ab.yml` + `scripts/ab_variants.sh`, attribution `scripts/ab_attribution.sh`.
- Quality: 3 review rounds, P0 = P1 = 0; ~600 tests, clippy pedantic clean, CI green.

## Economics today
~ -1 to -1.5 bps per fill net. Edge at the fill ~ +2 bps, 5 s markout ~ -3 bps: adverse selection eats the spread. Worst on the slow venues (48 h, 5 s markout net of fees: Binance -1.2, Coinbase -2.4..-3.2, Kraken -4.2..-4.8 bps), but Binance carries most of the volume. Paper fills assume we are first in the queue, so real results would be worse.

## Experiments (all paper; bar from S3 on = > 0.3 bps on both symbols vs an identical copy)

| # | Idea | Where tested | Result (net bps vs reference) | Verdict |
|---|---|---|---|---|
| S2-T03 | Microprice fair value + Binance OFI shift | live A/B, swapped symbols | ETH +, BTC - (sign flips by symbol) | not adopted |
| S2-T02 | Toxicity-adaptive spread (markout EWMA, VPIN, large prints) | live A/B x2 | BTC 2-28 fills in hours: widening leaves the touch, paper fills only at the touch | not adopted, default off |
| T-06 B | Venue spread offset coinbase +1 / kraken +2 bps | live A/B vs A/A | ETH -0.27, BTC +0.10 | not adopted |
| T-06 D | Double offset coinbase +2 / kraken +4 | live A/B vs A/A | ETH +0.03, BTC +0.19 | not adopted |
| T-09 | Inventory age limit (reducing side to the touch) | live A/B | no gain on either symbol | not adopted, default off |
| S3-O00 | A/A noise floor (two identical bots) | live, 6 h | ETH 0.30, BTC 0.09 bps | = the bar |
| S3-E01 | Event-driven requote (on every book update, not 500 ms timer) | live A/B vs A/A, 6 h | ETH -0.00, BTC +0.02 | not adopted, default off |
| S3-E03 | Lead-venue fair value (Coinbase/Kraken around Binance + basis) | backtest, 5 windows x 3 warmups | ETH +0.11, BTC +0.08 | not adopted, default off |
| S3-E02 | Pull the exposed side on Coinbase/Kraken on a Binance move | backtest, same grid | best ETH +0.29, BTC +0.15; cuts their fills 50-84 % | not adopted, default off |
| E02+E03 | Both | backtest | ETH +0.29, BTC +0.09 | not adopted |

Conclusion so far: every fix aimed at "we get picked off" moves results inside the noise. The core parameters (base spread, size, skew) were never tuned on data, and there is no model-based quoting yet.

## Open (not started)
- S3-B04: tune base spread / size / skew / quote life on the backtest (walk-forward, hold-out day).
- S3-B02: queue-aware paper fills (honest P&L).
- S3-T01: Avellaneda-Stoikov quoting (spread and reservation price from volatility, fill intensity, inventory).
- S3-B03: replay wave-A ideas in the backtest vs live (validates the backtest).
- S3-R: sprint review; also check why variant E hit the risk order-rate cap (157 / 73 rejects) despite its own budget.
- Owner: Telegram token (F-01), rotate dev password/PIN (SEC-1), merge PR #7.
- Live trading: out of scope until gates G0-G11 (docs/ROLLOUT.md).

## Restart
1. Start Docker Desktop.
2. `docker compose up -d` -> dashboard http://localhost:3300 (dev login, see CLAUDE.md), health `curl -s localhost:8080/api/health` (ETH), `:8081` (BTC).
3. Optional A/B stand: `bash scripts/ab_variants.sh up` (variants are defined in docker-compose.ab.yml).
4. Backtest without live bots: only `timescaledb` is needed (`docker compose up -d timescaledb`), then `research/s3_backtest/run.sh eth <from> <to>`.

## Docs map
- Spec: docs/SPEC.md, MM_BOT_V2.md (owner's original spec) - Architecture: docs/ARCHITECTURE.md - Plan: docs/plan.md - Log: docs/STATE.md
- Ops: docs/RUNBOOK.md, docs/ROLLOUT.md, docs/RELEASE.md - Reviews: docs/REVIEW.md, docs/review/
- Ideas backlog: docs/PROPOSALS.md - Backtest: research/s3_backtest/REPORT.md, E02_E03.md
