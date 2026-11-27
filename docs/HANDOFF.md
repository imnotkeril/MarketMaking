# Handoff
status: active
date: 2026-11-27
from-chat-tokens: 175000

## Goal
Paper MM bot: finish S3 (beat adverse selection) and keep the dashboard fully working. Plan: docs/plan.md Sprint S3.

## State
- Done today: S3-O00 noise floor (0.30 ETH / 0.09 BTC bps; offsets B/D rejected), S3-B01 backtest merged (7d3362f, 567 tests green), dashboard panel fixes 304d209 (verified in browser), STATE 70a46c9.
- Running: main stack (bot :8080, bot-btc :8081, dashboard :3300) + A/B stand mm-ab (B/C/D/E, :8090-8097). Variant E = event_driven, window 07:40-13:40Z.
- Not deployed yet: B01 clock/paper changes and `crates/dashboard_api/src/history.rs` (signal `regime`, title-case venue) - need a bot image rebuild. Regime Transitions panel stays 0 until then.
- Branch/commit: develop @ 70a46c9 + this note, not pushed (origin is behind by ~6 commits).

## Decisions
- Dashboard pages 2-8 are real (not stubs); SPEC updated.
- Strategy search goes through the backtest (6 h replay ~10 s); live A/B only to confirm 1-2 finalists vs A/A, bar 0.3 bps on both symbols.

## Next
1. At/after 13:41Z: `bash scripts/ab_variants.sh report 2026-11-27T07:40:00Z 2026-11-27T13:40:00Z`; compare mm_ab_*_e vs mm_ab_*_c (net bps, markout_5s, fills); `docker logs mm-ab-eth-e-1 > e.log 2>&1` in the scratchpad (same for btc-e) and count `order budget spent` / `max_orders_per_window`. Adopt E01 only if E beats C by > 0.3 bps on both symbols; tick S3-E01 in docs/plan.md, STATE line, commit.
2. After the verdict: rebuild and restart the bots on the new image (`docker compose up -d --build bot bot-btc` then `bash scripts/ab_variants.sh up`), check health + Regime Transitions panel on /microstructure; push develop (owner pre-approved push/PR; owner merges).
3. Then S3-E02 / S3-E03, tested first in the backtest (`research/s3_backtest/run.sh`), each can run as its own parallel session.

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
