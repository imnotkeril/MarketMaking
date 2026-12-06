# Handoff
status: consumed
date: 2026-12-07
from-chat-tokens: 300000

## Goal
Phase F1 of the trading platform (docs/platform/BLUEPRINT.md, owner-approved 2026-12-07): perps data + venues,
instrument catalog, fees as data, recorder, `platform` binary on :8085, MM fee-tier matrix. Paper / public data only.

## State
- Done: F0 blueprint (BLUEPRINT, STRATEGIES, FEES, knowledge/), roadmap slides 18-22 in artifact Ax1XLrzeJ6Dqwrai6zZ1oG
- Done: F1 plan in docs/plan.md (F1-00..F1-V01); F1-01 `shared_core::market` (ids, Instrument, MdEvent, trait MarketData)
- Done: F1-02 `shared_core::fees` + loader `bot_core::platform::fees` + `config/fees/*.yaml` (9 venues)
- Running: docker stack marketmaking-* (8 containers); ETH `bot` is halted (`Killed`, daily loss 303.84 > 300, 2026-12-06 22:23 UTC) - owner decides on resume via PIN
- Branch/commit: develop @ 9df6564 + this note, tree clean, 8+ commits ahead of origin (not pushed)

## Decisions
- F1 scope as proposed: perps Binance USD-M + Bybit linear + OKX swap, spot Gate + MEXC; full books ~20 instruments, BBO rest; tiers retail + 2 VIP + MM what-if; CScalp hotkeys (F2); bot/bot-btc untouched until F3 - owner 2026-12-07
- Fee yaml loader lives in bot_core (config crate); shared_core stays parser-free; rates quoted as strings in yaml (exact Decimal)
- Daily-loss gauge bug (F1-00) ships with the next bot rebuild, not alone (avoid restarting paper runs)

## Next
1. Run `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task F1-03`, then build perp connectors in `crates/bot_core/src/platform/connectors/{mod,binance_usdm,bybit,okx,clock}.rs` implementing `shared_core::market::MarketData` (streams per plan F1-03; reuse reconnect/parse patterns of `bot_core/src/market_data/binance.rs` and funding pollers in `arb/funding.rs`); fixture parser tests per stream
2. F1-04 Gate + MEXC spot connectors (REST polling like `screener/venues.rs`), then F1-06 recorder + migration 021 (`pf_*` tables, idempotent raw_sql like 018-020)
3. F1-05 catalog, F1-07 `platform` binary + compose + `/data` page; start 24 h recording before F1-08 matrix

## Open questions
- Resume the halted ETH paper bot? (owner, PIN)
- Push develop / PR #7 / Telegram token / rotate dev PIN / delete scratch volumes - still pending from earlier

## Traps
- Cargo only in docker: `MSYS_NO_PATHCONV=1 docker run --rm -v "$(pwd):/src" -v mm-cargo-reg:/usr/local/cargo/registry -v mm-target:/src/target -w /src -e SQLX_OFFLINE=true rust:1-bookworm bash -c '...'`; one build at a time
- Aggressor side differs per venue (Binance `m=true` = seller aggressor; check Bybit/OKX live against best bid/ask)
- Host clock ~2.8 s behind exchanges: stamp exchange time, staleness on local receive time
- Python stdout on this host is cp1251: wrap with utf-8 when printing non-ASCII

## Verify
- `git status -sb` (develop, clean)
- docker cargo: `cargo test -q -p shared_core market:: fees::` and `cargo test -q -p bot_core --lib platform::` (10 + 6 + 2 pass)
- `docker ps --format "{{.Names}} {{.Status}}"` (8 marketmaking-* up)
