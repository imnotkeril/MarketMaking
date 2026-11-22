# Handoff
status: active
date: 2026-11-22
from-chat-tokens: 245000

## Goal
Hardening sprint of the MM bot (Rust paper market maker + Next.js terminal): make it work, look like docs/reference, and actually trade on paper. Paper only, never live.

## State
- Done this chat: H-B7b (steady-state fills: Coinbase maker-side parse + no re-centre on size change), H-B9 (spurious risk kills: capital base + last-known-mid marking), H-B10 (skew sign per SPEC 5.4 + never cross the touch). Bots now quote two-sided around the market; positions converged to ~+0.2 on both pairs.
- Running: full Docker stack (`docker compose up -d`), both bots Up and trading on paper, dashboard on http://localhost:3300.
- Branch/commit: develop @ see `git log -1`, tree clean; pushed to origin up to 136f4f0 (user yes), later commits local.

## Decisions
- Inventory skew is SUBTRACTED (SPEC 5.4, Avellaneda-Stoikov). SPEC 8.2 text says the opposite and is economically wrong; the ТЗ file was not edited - tell the user.
- Post-only quotes are clamped to the touch (bid <= best bid, ask >= best ask) because |skew| can exceed the half-spread.
- `risk.capital_usd` = 10000 (paper notional, serde default) is the equity base for daily loss and drawdown. With it, max_drawdown 20% ($2000) binds far later than daily loss $200 - user may want to tune.
- A regime size change re-sends at the passive prices; only max_quote_life_ms (30 s) re-centres.

## Next
1. Open http://localhost:3300 (password admin, PIN 000000) and confirm Fills Feed, P&L, Print Chart triangles and Inventory show the flowing fills for ETH and BTC; fix any panel that stays empty.
2. H-B8: add current drawdown fraction to the position WS message (crates/dashboard_api/src/serializers.rs PositionDto <-> dashboard/types/index.ts), source it from the risk publisher (main.rs spawn_risk_publisher already computes `drawdown` each second), show utilisation (drawdown / max_drawdown_pct) in the Max Drawdown tile of dashboard/components/panels/InventoryRisk.tsx.
3. Ask the user: yes for the H-V1 kill/restart test on running bots (KILL via PIN on bot-btc, restart, confirm P&L/fills restored).

## Open questions
- User yes needed: kill/restart test on running bots. Each further push needs its own yes.
- Tell user: SPEC 8.2 skew text contradicts 5.4 (implemented 5.4); capital_usd 10000 default OK?

## Traps
- Paper fill model has no queue position: a bid joined at the touch fills on every sell print (1635 BTC prints while buying back a short). Optimistic; known limitation.
- Docker VM clock ~8 s behind exchange timestamps; quoting stale check uses exchange ts so age clamps to 0.
- Regime flips TRENDING/CHAOTIC/RANGING about every 10 s (no hysteresis) - not fixed.
- PowerShell `git commit -F -` with a here-string does not pipe; write the message to a scratch file and pass its path.
- Built-in browser pane is hidden and crops screenshots: use a headless Chrome CDP script (login via POST /api/login, seed localStorage mm_bot_jwt / mm_bot_pair).
- Do not run `npm run build` while `next dev` uses the same .next.
- Auto-mode blocks acting on running bots (kill API) without an explicit user yes.

## Verify
- `cargo test --workspace` (202 pass) and `cargo clippy --workspace --all-targets -- -D warnings`
- `docker compose exec -T timescaledb psql -U mm_bot -d mm_bot -c "select symbol, side, count(*) from fills where ts > now() - interval '10 minutes' group by 1,2"` shows BUY and SELL for both pairs
