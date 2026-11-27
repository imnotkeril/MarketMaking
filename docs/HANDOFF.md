# Handoff
status: consumed
date: 2026-11-27
from-chat-tokens: 210000

## Goal
Make the paper MM bot profitable (S2 closed at ~-1.5 bps/fill, adverse selection). Sprint S3 in docs/plan.md: event-driven requote, lead-venue pricing, backtest loop.

## State
- Done: S3-E01 code (event-driven requote behind `quoting.event_driven`, order budget = risk cap 45/10 s, event path leaves 4 Places to the cycle); tests 553 green, clippy clean. Plan item not ticked yet: needs the A/B verdict.
- Running: main stack (bot ETH :8080, bot-btc :8081, dashboard :3300) + A/B stand mm-ab: B :8090/:8093, C = A/A :8091/:8094, D :8092/:8095, E = event_driven :8096 (eth-e) / :8097 (btc-e), E started 07:34Z.
- Running: parallel session `s3-b01-backtest` (local_80dd6747-b003-4172-9135-e4611b9a45bc) does S3-B01 (Clock + backtest bin) in its own worktree branch; it uses cargo target volume mm-t2.
- Branch/commit: develop @ 89ad32c + this note, tree clean.

## Decisions
- Long independent tasks go to parallel sessions (user asked): start them as soon as a task does not depend on a running A/B.
- E variants were started alone (`ab_variants.sh up eth-e btc-e`) on a rebuilt image; B/C/D and controls were not recreated, so the A/A window stays valid.

## Next
1. At/after 12:31Z, S3-O00: `bash scripts/ab_variants.sh report 2026-11-27T06:30:00Z 2026-11-27T12:30:00Z`; record |C - control| net bps per symbol (noise floor) and B/D vs C in docs/STATE.md; commit.
2. At/after 13:40Z, E01 verdict: `bash scripts/ab_variants.sh report 2026-11-27T07:40:00Z 2026-11-27T13:40:00Z`; E vs C per symbol (net bps, markout_5s); dump `docker logs mm-ab-eth-e-1` / `btc-e-1` to a file and count `order budget spent` and `max_orders_per_window` rejects. Adopt only if E beats C on both symbols by more than the noise floor; tick S3-E01, STATE line, commit.
3. When the B01 session reports: review its branch diff (refs/heads/...s3-b01-backtest), ask the owner before merging into develop. Then E02/E03 (depend on E01) - each can run as its own parallel session.

## Open questions
- Owner: merge PR #7; Telegram token (F-01); rotate dev password/PIN (SEC-1).

## Traps
- Do NOT rebuild the bot image or recreate stand containers before 13:40Z (A/B windows running).
- Cargo only in docker: `MSYS_NO_PATHCONV=1 docker run --rm -v "E:/Main/Dev/Rust/MarketMaking:/src" -v mm-cargo-reg:/usr/local/cargo/registry -v mm-t:/src/target -w /src -e SQLX_OFFLINE=true rust:1-bookworm bash -c "cargo test --workspace"`.
- Bash heredocs break/mangle: write python edit scripts with Write, run them.
- `docker logs` is summarised by a wrapper: redirect to a file, then read it.
- Kraken (thin USDT books) runs at the order budget in variant E: book flicker triggers requotes every ~100 ms.
- Variant health needs `-H 'Host: localhost:8080'`; host may power off: start Docker, `docker compose up -d`, `bash scripts/ab_variants.sh up`.

## Verify
- `curl -s localhost:8080/api/health; curl -s localhost:8081/api/health; bash scripts/ab_variants.sh status`
- `git log --oneline -2` shows 89ad32c and the handoff commit on develop; `git status` clean.
