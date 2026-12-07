# Handoff
status: consumed
date: 2026-12-07
from-chat-tokens: 245000

## Goal
Phase F1 of the trading platform (docs/platform/BLUEPRINT.md, owner-approved all of F1): perps + spot public data,
instrument catalog, fees as data, recorder, `platform` binary on :8085 with `/data` page. Paper / public data only.
Coordinator session asked: F1-05, then F1-07 (F1-00 if it fits), stop and report before F1-08 (needs 24 h of data).

## State
- Done: F1-01, F1-02, F1-03 (perp connectors), F1-04 (Gate/MEXC spot), F1-06 (recorder + dq + migration 021)
- Running: docker stack marketmaking-* (8 containers); ETH `bot` halted since 2026-12-06 (owner decides, PIN)
- Branch/commit: develop @ dcd52ea + this note, tree clean, not pushed

## Decisions
- Spot poller shared in `connectors/spot.rs`; maker fees via inherent `instruments_with_fees()` (Instrument has no fee field)
- Recorder samples busy streams (book/mark 1 s, BBO on change <= 5/s, OI <= 1/10 s, funding on change or 1/min)
- Migration 021 applied by the platform binary via `recorder::ensure_schema` (raw SQL), like 018-020; live DB not touched yet
- Live smoke tests are `#[ignore]` per connector (`smoke::run(.., check_side)`); MEXC side check off (see Traps)

## Next
1. Run `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task F1-05`, then build `crates/bot_core/src/platform/catalog.rs` + `config/platform.yaml`: refresh 30 min from the 5 connectors -> upsert `platform_instruments` (vol, median spread, depth 10/50 bps, OI, class T1/T2/T3, record_mode full|bbo|off; full = BTC/ETH/SOL/XRP/DOGE perps x 3 venues + 5 T2 Binance perps)
2. F1-07: `src/bin/platform.rs` (connectors -> one channel -> recorder; catalog task; API `/api/health`, `/api/pf/{catalog,streams,fees}`, WS msgpack `pf_state` 1 Hz), compose service `platform` 127.0.0.1:8085, page `/data`; DTOs `Pf*` synced serializers.rs <-> types/index.ts; start 24 h recording
3. F1-00 daily-loss gauge only if it fits (ships with the next bot rebuild); then report to the coordinator and stop before F1-08

## Open questions
- Resume the halted ETH paper bot? (owner, PIN)
- Push develop / PR #7 / Telegram token / rotate dev PIN / delete scratch volumes - still pending

## Traps
- Cargo only in docker: `MSYS_NO_PATHCONV=1 docker run --rm -v "$(pwd):/src" -v mm-cargo-reg:/usr/local/cargo/registry -v mm-target:/src/target -w /src -e SQLX_OFFLINE=true rust:1-bookworm bash -c '...'`; add `rustup component add clippy` before clippy; one cargo filter per call
- Binance USD-M WS: `/public` (depth, bookTicker) vs `/market` (aggTrade, markPrice, forceOrder); legacy root drops the latter
- OKX REST 403 without User-Agent; WS port 443 (8443 retiring). Binance bookTicker ~780 msg/s for 5 perps
- MEXC public trade side ~random vs tick rule and book (Gate fine): recheck screener S6 MEXC fill model before F1-08 uses MEXC
- MEXC REST 429s fast from this IP (screener shares it): keep spot poll sets small
- Host clock ~4.5 s behind exchanges: exchange ts for events, ts_local for staleness

## Verify
- `git status -sb` (develop, clean)
- docker cargo: `cargo test -q -p bot_core --lib platform::` (49 pass, 6 ignored) and `cargo clippy -q --workspace --all-targets -- -D warnings`
- `docker ps --format "{{.Names}} {{.Status}}"` (8 marketmaking-* up)
