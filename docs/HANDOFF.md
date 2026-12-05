# Handoff
status: consumed
date: 2026-12-06
from-chat-tokens: 300000

## Goal
Sprint S4 "platform modules" (docs/plan.md, section Sprint S4): six modules in order, each = tasks in plan, short research, implement, test, evaluate, `research/<module>/REPORT.md`, check -> tick plan -> one STATE line -> local commit -> push develop. Then docs/S4_SUMMARY.md. Owner goal = skill, not profit (docs/VISION.md, research/mm_research/SUMMARY.md). User talks Russian; code/docs/commits English.

## State
- S4-H01 honest paper DONE (ea5d1c3, pushed): queue model + md latency + real fees in paper.rs/config; backtest REPORT research/s4_honest_paper/REPORT.md. **Open bit:** live paper comparison running since 2026-12-05 18:53Z: main `bot` (ETH) / `bot-btc` (BTC) are honest, A/B stand `eth-o` (:8098) / `btc-o` (:8099) run `MM_PAPER_PROFILE=optimistic`. After >= 3-6 h: `bash scripts/ab_variants.sh report 2026-12-05T19:00:00Z <to>` (control = honest, mm_ab_eth_o / mm_ab_btc_o = optimistic), append a "Live paper" table to that REPORT, then `docker compose -f docker-compose.ab.yml stop eth-o btc-o`.
- WIP commit c7daf66 (pushed), not yet ticked:
  - S4-S01 signals: `research/s4_signals/signal_ic.py` ran on all data 2026-11-23..28 and published `research_results.signal_ic`; tables in research/s4_signals/out/ic_summary.md (gitignored, re-run takes ~10 min). Infra done: migration 17 `research_results`, `crates/dashboard_api/src/research.rs` (`GET /api/research/{kind}`, test), `ResearchResultDto` + `ResearchResult` type (contract in sync), dashboard page `/research` (SignalIcPanel heatmap + GenericResearchPanel for kinds honest_paper, longtail, arbitrage, polymarket, dex; payload `{title, summary[], tables[{title, columns, rows, note}]}`). tsc + lint passed; clippy clean; **`npm run build` and a browser check of /research not done yet**; bot images were rebuilt at 18:50Z so the endpoint is live on :8080. Left: write research/s4_signals/REPORT.md (first look: Binance ETH imbalance/microprice OOS IC ~0.3, R^2 ~8 % at 1-5 s, hit ~85 % on non-zero moves, but moves are ~1 tick: compare `capture_bps` / `abs_move_bps` with half-spread + 7.5 bps fee), `python research/s4_honest_paper/publish.py`, verify page, tick, STATE, commit, push.
  - S4-L01 long-tail: Gate.io chosen (MEXC WS is protobuf now). `research/s4_longtail/gate_recorder.py` is RUNNING in the background on the host (python, nohup, 14 h from ~18:45Z 2026-12-05) recording XTEN_USDT (new, 5 days), MEME_USDT, ELIZAOS_USDT, BTC_USDT into md_book/md_trades venue 'gate'. `research/s4_longtail/paper_mm.py` = offline paper MM with the same queue rules (written, NOT run/tested yet). Gate fee VIP0 10/10 bps (9 with GT; some sources/API pair field say 20) -> sweep 10 and 20. Left: test paper_mm.py, run h_bps grid per coin + Gate BTC + a Binance BTC hour for the majors comparison (or use M1 honest Rust numbers), REPORT, publish kind `longtail`.
  - S4-A01 arbitrage: `research/s4_arbitrage/funding_carry.py` ran (90 d: BTC funding ~5 % APR, net on capital ~3 %, ETH ~2 %, SOL/DOGE 1-3 %, switching rule worse; below T-bills). `cross_exchange.py` ran with --no-publish, output in research/s4_arbitrage/out/cross_exchange_run.log + cross_exchange.csv. Left: REPORT, a publish step for kind `arbitrage` (generic tables; cross_exchange.py currently publishes kind `arbitrage_cross` which the page does not show - switch it), tick.
- Not started: S4-P01 Polymarket, S4-D01 DEX (Uniswap v3 LP sim + Hyperliquid paper MM), S4_SUMMARY.
- Running containers: timescaledb, redis, bot, bot-btc, dashboard (:3300), A/B eth-o, btc-o.

## Decisions
- Honest = default config; optimistic kept as env profile, for comparison only.
- Research tools are Python on the host (pandas/numpy/psycopg2 present; DB 127.0.0.1:5434, creds read from .env by research/common/mmdb.py, never printed) and publish one JSON row per kind to `research_results`; the dashboard renders it. Rust engine stays on the three majors; long-tail / Polymarket / DEX are offline/paper Python sims with the same queue rules (porting a 4th venue into the Rust Venue enum is a follow-up).
- Gate.io over MEXC (JSON WS, `spot.order_book` snapshots, no sequence handling).

## Next
1. Live M1 report (see State), stop eth-o/btc-o.
2. Finish S4-S01 (REPORT, dashboard build + browser check of /research with login admin / PIN per CLAUDE.md), tick, commit, push.
3. S4-L01 (recorder has data by then), S4-A01 REPORTs, tick, commit, push each.
4. S4-P01 Polymarket: public CLOB data only (gamma-api markets, clob book / price history, WS market channel); check current liquidity-rewards rules in official docs (docs.polymarket.com); paper maker with rewards accounting. No wallet/orders/keys.
5. S4-D01 DEX: Uniswap v3 LP sim on historical pool data (public subgraph / free source; fees vs LVR), Hyperliquid order book paper MM via public WS (`wss://api.hyperliquid.xyz/ws`, l2Book + trades).
6. docs/S4_SUMMARY.md, final STATE line, push, report.

## Open questions
- None blocking. Owner-only: PR #7 merge, Telegram token, PIN rotation.

## Traps
- Cargo only in docker: `docker run --rm -v "$(pwd):/src" -v mm-cargo-reg:/usr/local/cargo/registry -v mm-t:/src/target -w /src -e SQLX_OFFLINE=true rust:1-bookworm bash -c "cargo clippy --workspace --all-targets -- -D warnings"` (MSYS_NO_PATHCONV=1). Do not use `--all-features` (pulls pyo3 / python link error). shared_core tests: `cargo test -p shared_core --features venues`.
- Backtest grid helper: `research/s4_honest_paper/sweep.sh build|run` (BT_TARGET_VOL=mm-t), reuses research/s3_backtest/e02_e03_job.sh with OUT_ROOT.
- Bash heredocs mangle `\n` / backslashes inside python edit scripts: write the script with Write, then run it.
- Real fees trip the $300 daily-loss kill in busy windows (d23b) - expected, explained in the M1 REPORT.
- Foreground `sleep` is blocked; use background runs.

## Verify
- `git log --oneline -3` shows c7daf66 / ea5d1c3 on develop, `git status -sb` in sync with origin.
- `curl -s localhost:8080/api/health`; `bash scripts/ab_variants.sh status` (8098/8099 ok).
- `docker compose exec -T timescaledb sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -Atc "select symbol,count(*) from md_trades where venue=\'gate\' group by 1"'` grows.
