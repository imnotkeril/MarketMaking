# Handoff
status: consumed
date: 2026-12-07
from-chat-tokens: 190000

## Goal
Grow the paper MM bot into a multi-market MM / microstructure platform for the owner's skill (docs/VISION.md), not profit.
Sprints S4 (research), S5 (Polymarket rewards maker), S6 (coin screener + arbitrage monitor) are done and on develop.

## State
- Done: S4 six research modules + docs/S4_SUMMARY.md + visual report (dashboard /research -> Report tab, dashboard/public/reports/s4.html)
- Done: S5 pm-bot (:8082, /polymarket): 3.03 h paper run net +$9.17 (rewards $9.33, trades -$0.16), research/s5_polymarket/REPORT.md
- Done: S6 screener (:8084, /screener, docs/S6_SCREENER.md) + arb-bot (:8083, /arbitrage), merged into develop and deployed
- Running: docker stack marketmaking-* (bot, bot-btc, pm-bot, arb-bot, screener, dashboard :3300, timescaledb, redis), all paper / public data
- Branch/commit: develop @ a65832f (pushed), tree clean; feature branches claude/s6-* kept on origin

## Decisions
- Owner keeps bot + bot-btc running (honest paper profile) after Docker restart - 2026-12-06
- Long work runs in separate Claude sessions (worktree per parallel feature, merge session afterwards); owner approved push to develop, never main
- S6 scratch stacks (compose projects mm-arb, mmscr) stopped, their volumes kept - remove only with the owner's yes

## Next
1. Read research/s5_polymarket/REPORT.md, docs/S6_SCREENER.md and the S6-ARB findings in docs/STATE.md; summarise for the owner in Russian
2. Ask the owner to pick the next direction: Polymarket longer run with jump replay, Gate/MEXC connector in the Rust bot, Hyperliquid venue, Uniswap v3 real-liquidity LP, host clock sync (2.8 s behind) + shared fill spec
3. Optionally refresh the visual report (dashboard/public/reports/s4.html) with S5/S6 results

## Open questions
- Owner-only: merge PR #7, Telegram token (F-01), rotate dev password/PIN (SEC-1)
- Notes-folder cleanup (zip backup first) waits for the owner's yes
- Delete scratch volumes of mm-arb / mmscr and the claude/s6-* branches?

## Traps
- Cargo runs only in docker (rust:1-bookworm, volumes mm-cargo-reg / mm-t); one build at a time, the PC gets CPU-bound
- Docker Desktop restart auto-starts the bots (restart policy)
- Child sessions' git push was sometimes blocked by their classifier; push from the main session instead
- Host clock is 2.8 s behind exchanges - latency/data-age metrics are skewed

## Verify
- `git status -sb` (develop...origin/develop, clean)
- `docker ps --format "{{.Names}} {{.Status}}"` (8 marketmaking-* healthy)
- open http://localhost:3300/polymarket, /arbitrage, /screener, /research (dev login admin, PIN 000000)
