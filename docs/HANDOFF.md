# Handoff
status: consumed
date: 2026-11-22
from-chat-tokens: 395000

## Goal
Hardening sprint of the MM bot (Rust paper market maker + Next.js terminal): make it work, look like docs/reference, and actually trade on paper. Paper only, never live.

## State
- Done: H-F4 canvas Print Chart, H-F5 ref-2 visual pass + layout + real limits + pair hydration, H-F6 secondary pages (JWT clients, empty states), root README, H-B7 (engine now places paper orders; fills flow).
- Done (partial): H-V1 QA: Live populated in 10 s at 1440/1600/1920, pair isolation, 0 console errors on 9 routes.
- Running: nothing. Docker engine was found stopped at the end of the chat.
- Branch/commit: develop @ aed526f, tree clean, nothing pushed.

## Decisions
- Passive requote rule (plan_requote in quoting/engine.rs) - re-centring both sides every cycle made fills impossible; a side the market moves toward now keeps its price.
- Inventory drawdown tile shows the config limit only - backend does not publish current drawdown (H-B8).
- Large-print threshold is USD notional, shared by Print Chart and Tape (uiStore) - same meaning for ETH and BTC.
- Live grid id bumped to live-trading-v2 so old saved layouts do not hide the new default.

## Next
1. Start Docker Desktop, `docker compose up -d`, then check fills for both pairs: `docker compose exec -T timescaledb psql -U mm_bot -d mm_bot -c "select symbol, side, count(*) from fills group by 1,2"`; open http://localhost:3300 and confirm Fills Feed, P&L, Print Chart triangles show them.
2. Ask the user for a yes on the H-V1 remainder (KILL via PIN on bot-btc, then restart it, confirm P&L/fills restored) and for pushing develop.
3. H-B8: publish current drawdown fraction in the position WS message (serializers.rs <-> dashboard/types/index.ts) and show utilisation in Inventory & Risk.

## Open questions
- User yes needed: kill/restart test on running bots; push develop to GitHub.

## Traps
- Built-in browser pane is hidden and crops screenshots: use headless Chrome CDP script (rebuild like scratchpad shot.mjs: login via POST /api/login, seed localStorage mm_bot_jwt / mm_bot_pair, Page.captureScreenshot).
- `next dev` caches tailwind.config: restart the dev server after token changes. Dev server must run from dashboard/ (launch.json uses cmd /c cd dashboard).
- Do not run `npm run build` while `next dev` uses the same .next.
- Auto-mode classifier blocks acting on the running bots (kill API) without an explicit user yes.
- Bash heredocs with nested quotes broke once; write Python patch scripts to a file instead.

## Verify
- `cargo test --workspace` (197 pass) and `cargo clippy --workspace --all-targets -- -D warnings`
- `cd dashboard && npx tsc --noEmit && npx next lint && npm run build`
