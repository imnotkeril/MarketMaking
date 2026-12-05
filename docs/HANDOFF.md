# Handoff
status: consumed
date: 2026-12-06
from-chat-tokens: 170000

## Goal
Sprint S4 "platform modules" (docs/plan.md Sprint S4): finish modules L01, P01, D01, the live M1 comparison, then docs/S4_SUMMARY.md. Each: check -> tick plan -> one STATE line -> local commit -> push develop. Owner goal = skill, not profit. Paper only: public data, no keys / wallets / orders.

## State
- Done (local commits): S4-S01 signals (13e5bdc, REPORT + /research verified in browser), S4-A01 arbitrage (743efd0, REPORT + publish.py kind `arbitrage`), WIP 85a7731 (Polymarket recorder + paper_mm.py, Hyperliquid recorder) + empty-df guard commit.
- **Push not done**: `git push origin develop` was denied by the auto-mode classifier in this session; 4+ commits are ahead of origin. Ask the user to allow / run the push.
- Running on the host (nohup python, survive the chat; check with `Get-CimInstance Win32_Process -Filter "name='python.exe'"`):
  - `research/s4_longtail/gate_recorder.py` (14 h from 18:45Z 2026-12-05) -> md_book/md_trades venue `gate`.
  - `research/s4_polymarket/recorder.py record --hours 10` (from ~19:08Z) -> research/s4_polymarket/data/events-<hour>.jsonl.gz (gitignored); markets in data/markets.json (10 rewarded markets: 7 with pools $500-1000/day, 3 with $3/day). Markets are quiet: only ~20 events (initial books) in the first minute.
  - `research/s4_dex/hl_recorder.py BTC ETH HYPE NEAR WIF --hours 10` (from ~19:07Z) -> md_book/md_trades venue `hyperliquid`, symbol `COIN/USD`.
- Containers: timescaledb, redis, bot, bot-btc (honest), dashboard :3300, A/B eth-o/btc-o (optimistic) since 18:53Z 2026-12-05.

## Decisions
- Polymarket sim uses the YES token's unified book (YES bid = Q_one side, YES ask = Q_two side); crowd treated as one maker -> our reward share is a lower bound. Rules from docs.polymarket.com (checked 2026-12-06): S=((v-s)/v)^2, c=3, mid in [0.10,0.90] for single-sided, 1 sample/min, maker fee 0.
- Hyperliquid stored in the shared md_book/md_trades tables so research/s4_longtail/paper_mm.py-style replay can be reused.
- cross_exchange.py now publishes via s4_arbitrage/publish.py (kind `arbitrage`); kind `arbitrage_cross` is obsolete.

## Next
1. After >= 3 h of data (from ~22:00Z 2026-12-05): `cd research/s4_polymarket && python paper_mm.py --no-publish`; check NO-token trades are not double counted (compare transaction_hash across the two assets in the events), fix, write publish.py (kind `polymarket`, generic {title, summary, tables}) + REPORT.md (fills, inventory, rewards vs adverse selection/markouts, reward APR on capital), tick S4-P01.
2. S4-L01: test/run research/s4_longtail/paper_mm.py on gate data (h_bps grid, fees 10 and 20 bps), compare with M1 honest Rust numbers, REPORT, publish kind `longtail`, tick. Then S4-D01: Hyperliquid paper MM (reuse the long-tail sim on venue `hyperliquid`, fees: check docs, base tier perps maker ~1.5 / taker ~4.5 bps) + Uniswap v3 LP sim (fees vs LVR on a public pool history, e.g. ETH/USDC 5 bps), REPORT, publish kind `dex`, tick.
3. M1 live: `bash scripts/ab_variants.sh report 2026-12-05T19:00:00Z <now>` (control honest vs mm_ab_eth_o / mm_ab_btc_o optimistic), append "Live paper" table to research/s4_honest_paper/REPORT.md, `docker compose -f docker-compose.ab.yml stop eth-o btc-o`. Then docs/S4_SUMMARY.md, final STATE line, push (if allowed).

## Open questions
- User: allow `git push origin develop` (classifier denied it in this session).

## Traps
- Bash heredocs mangle `\n` inside python edit scripts: use the Edit / Write tools.
- recorder.py gzip: flushed every 30 s of activity; paper_mm.py `_lines()` tolerates a missing gzip trailer.
- Cargo only in docker (see previous traps in git history of this file); not needed for the remaining Python modules.
- Foreground sleep is blocked; long runs go to the background.

## Verify
- `git status -sb` clean on develop; `git log --oneline -5`.
- `python -c "import sys;sys.path.insert(0,'research/common');import mmdb;c=mmdb.connect().cursor();c.execute(\"select venue,count(*) from md_trades where venue in ('gate','hyperliquid') group by 1\");print(c.fetchall())"` grows.
- `ls -la research/s4_polymarket/data` (events files grow).
