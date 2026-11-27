# Handoff
status: consumed
date: 2026-11-27
from-chat-tokens: 175000

## Goal
Paper MM bot: finish S3 (beat adverse selection) and keep the dashboard fully working. Plan: docs/plan.md Sprint S3.

## State
- Done today: S3-O00 noise floor (0.30 ETH / 0.09 BTC bps; offsets B/D rejected), S3-B01 backtest merged (7d3362f, 567 tests green), dashboard panel fixes 304d209 (verified in browser), STATE 70a46c9.
- Running: main stack (bot :8080, bot-btc :8081, dashboard :3300) + A/B stand mm-ab (B/C/D/E, :8090-8097). Variant E (event_driven) finished, not adopted.
- Not deployed yet: B01 clock/paper changes and `crates/dashboard_api/src/history.rs` (signal `regime`, title-case venue) - need a bot image rebuild. Regime Transitions panel stays 0 until then.
- Branch/commit: develop @ 70a46c9 + this note, not pushed (origin is behind by ~6 commits).

## Decisions
- Dashboard pages 2-8 are real (not stubs); SPEC updated.
- Strategy search goes through the backtest (6 h replay ~10 s); live A/B only to confirm 1-2 finalists vs A/A, bar 0.3 bps on both symbols.

## Next
1. E01 verdict done (STATE): not adopted, event_driven stays off. Stop variant E: `docker compose -f docker-compose.ab.yml stop eth-e btc-e`.
2. After the verdict: rebuild and restart the bots on the new image (`docker compose up -d --build bot bot-btc` then `bash scripts/ab_variants.sh up eth-b eth-c eth-d btc-b btc-c btc-d`), check health + Regime Transitions panel on /microstructure; push develop (owner pre-approved push/PR; owner merges).
3. Then S3-E02 / S3-E03 (E02 no longer depends on E01 being adopted), tested first in the backtest (`research/s3_backtest/run.sh`), each can run as its own parallel session.

## Open questions
- Owner: merge PR #7; Telegram token (F-01); rotate dev password/PIN (SEC-1).

## Traps
- Cargo only in docker (see CLAUDE.md commands; target volume mm-t).
- Bash heredocs mangle backslashes: write python edit scripts with Write, run them.
- `docker logs` output is summarised by a wrapper: redirect to a file, then grep it.
- Variant health needs `-H 'Host: localhost:8080'`.
- Browser screenshots of recharts can catch the bars mid-animation: wait or check the DOM before calling a chart empty.

## Verify
- `curl -s localhost:8080/api/health; curl -s localhost:8081/api/health; bash scripts/ab_variants.sh status`
- `git log --oneline -3` on develop shows 70a46c9 and the handoff commit; `git status` clean.
