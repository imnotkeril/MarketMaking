# Handoff
status: consumed
date: 2026-11-27
from-chat-tokens: 260000

## Goal
Make the paper MM bot profitable: S2 is closed (stable, ~-1.5 bps/fill from adverse selection). Sprint S3 in docs/plan.md attacks it: event-driven requote, lead-venue pricing, backtest loop.

## State
- Done: S2 all tasks; PR #7 (develop -> main) open, CI green, owner merges; S3 planned (docs/plan.md "Sprint S3").
- Running: main stack (bot ETH :8080, bot-btc :8081, dashboard :3300) + A/B stand `docker-compose.ab.yml` (project mm-ab, :8090-8095). Variants: B offsets coinbase 1 / kraken 2, C = A/A copy of control, D offsets coinbase 2 / kraken 4. A/A window 06:30-12:30Z 2026-11-27.
- Branch/commit: develop @ 7cc4b00, tree clean (this note commit on top).

## Decisions
- A/B rule: judge a variant vs the A/A copy on the same symbol, >= 6 h, same sign on ETH and BTC - the 2026-11-26 run had all ETH variants ahead and all BTC behind (instance bias, not knobs).
- One DB per variant (mm_ab_*), recorder off in variants - full isolation without symbol-keying every table.
- Microprice, toxicity widening (T02), inventory age (T-09) not adopted; all stay off.

## Next
1. S3-O00: `bash scripts/ab_variants.sh report 2026-11-27T06:30:00Z 2026-11-27T12:30:00Z`; record |C - control| per symbol (noise floor) and B/D vs C in docs/STATE.md; commit.
2. S3-E01 event-driven requote in crates/bot_core/src/quoting/engine.rs run loop (today: book updates only stored, `run_cycle` on a 500 ms ticker); config `quoting.event_driven`, `min_requote_ms`; respect 45 orders / 10 s per venue.
3. Add an E01 variant to docker-compose.ab.yml (needs an MM_* env override like the others in config.rs `apply_variant_overrides`), run >= 6 h vs A/A.

## Open questions
- Owner: merge PR #7; Telegram token (F-01); rotate dev password/PIN (SEC-1).

## Traps
- Cargo runs in docker only (Kaspersky blocks local build): see CLAUDE.md-style command in docs/STATE.md history; `rust:1-bookworm`, volumes mm-cargo-reg / mm-t, SQLX_OFFLINE=true.
- Bash heredocs mangle `\\`: write Python edit scripts to the scratchpad with Write, then run them.
- clippy pedantic too_many_lines = 100: `quote_venue` is at the limit; extract helpers.
- Variant health needs `-H 'Host: localhost:8080'` (host allowlist).
- Host sometimes powers off: Docker Desktop must be started, then `docker compose up -d` and `bash scripts/ab_variants.sh up`.
- Paper fills only at the touch: any continuous widening kills fills.

## Verify
- `curl -s localhost:8080/api/health; curl -s localhost:8081/api/health; bash scripts/ab_variants.sh status`
- `git log --oneline -1` shows the handoff commit on develop; `git status` clean.
