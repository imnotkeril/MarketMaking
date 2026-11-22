# QA H-V2 (BTC re-run) and H-V1 remainder

Date: 2026-11-22 (UTC 10:50-10:57). Local Docker stack, paper only. No code changed.

## Part A - H-V2 BTC: PASS
psql at 10:50:07 UTC (last 10 min; bot-btc restarted 10:45:45):
```
BTC/USDT|BUY|36   BTC/USDT|SELL|96   ETH/USDT|BUY|43   ETH/USDT|SELL|43
```
Re-check at 10:57:04: BTC BUY 118 / SELL 145, ETH BUY 27 / SELL 34.
Screenshot: docs/screenshots/live-fills-btc-1600.png (overwritten, 1600 wide).
| Panel | Result |
|---|---|
| Header | RUNNING, PAPER, FILLS 132 (= 36+96 in DB), NET PNL +$0.50, POSITION +0.003 BTC ($166) LONG 3% - PASS |
| Fills Feed | rows present (SELL binance 0.0001-0.0055 BTC), "Today: 132 Fills" - PASS (see note 1) |
| P&L | Realized +$0.54, Net +$0.50, equity line ends at +0.50 - PASS (see note 2) |
| Print Chart | 4 pink sell-fill triangles in 3m window; no blue buy triangle in that window - PASS (sell-heavy window) |
| Inventory | Net Position +0.00274 BTC ($167) LONG 3% (non-zero) - PASS |
| Max Allowed | +-0.0822 BTC ($5,000); exposure $167 / $5,000 - PASS (BTC and USD shown) |
| Risk tiles | MAX DRAWDOWN 0.00% / 20%, DAILY LOSS 0% / $300, KILL SWITCH OFF - PASS |

## Part B - H-V1 remainder (ETH bot, service `bot`, port 8080)
Kill endpoint: `POST /api/control/kill`, Bearer JWT (from /api/login) + body `{"pin":"000000"}` (rest_handlers.rs).

| # | Check | Result | Evidence |
|---|---|---|---|
| B1 | Baseline recorded | PASS | 10:51:22: DB fills today 5478, net +0.1681 ETH (DB sum = panel), realized -$60.89, net PnL -$63.42, drawdown 0.63% / 20%, RUNNING |
| B2 | Restart keeps fills/position/PnL | PASS | `docker compose restart bot` 10:51:42; health OK at 10:51:48 (Running, halted:false). At 10:52:08: DB fills 5478 (unchanged), panel Net Position +0.1681 ETH, Realized -$60.89, Net -$63.62 (only unrealized moved), header RUNNING, UPTIME 0h 0m. Trading resumed: 11 new fills by 10:54:00 |
| B3a | Kill accepted | PASS | 10:54:16 `{"ok":true,"mode":"Killed"}`; log "kill switch active: trading halted, all orders cancelled"; open orders cancelled on 3 venues |
| B3b | Dashboard stays alive | PASS | Page loaded/streamed after kill (WS connect at 10:54:31), no console errors beyond favicon |
| B3c | Header HALTED + reason | PASS | "HALTED KILL SWITCH ON: manual kill (dashboard) (10:54:16 UTC)"; Risk tile KILL SWITCH ON, "TRADING HALTED: manual..." |
| B3d | No new orders/fills 60 s | PASS | DB ETH fills total 5495 at 10:54:39 and 5495 at 10:55:40, max(ts) 10:53:27 (pre-kill). Bot log: 0 "order placed" after 10:54:17 (124 in the 15 s before) |
| B3e | REST health halted | PASS | `{"halt_reason":"manual kill (dashboard)","halted":true,"halted_at":"2026-11-22T10:54:16.302Z","mode":"Killed"}` at 10:54:19 and 10:55:41 |
| B3f | Screenshot | PASS | docs/screenshots/killed-eth-1600.png |
| B4 | Kill persistence after restart (gate G2 fact) | **Kill does NOT persist** | Restart 10:55:49: health `halted:false, mode:Running, halt_reason:null`, header RUNNING. ETH trades again: fills at 10:56:12 and 10:56:51 (4 fills after 10:54:16). Position restored consistently (-0.1246 at kill; -0.0078 after the 10:56:12 buy = DB sum) |
| B5 | Console errors, both pairs | PASS | Only `404 /favicon.ico` on both ETH/USDT and BTC/USDT; no JS errors, no failed API/WS requests |
| End state | Both bots running and trading | PASS | 10:57:04 both health `Running, halted:false`; 10-min fills: BTC 118/145, ETH 27/34 |

## Observations (not failures of the checks above)
1. Fills Feed in BTC screenshot shows only SELL rows in the visible 15 (buys exist in DB: 36); view is newest-first and sell-heavy.
2. BTC P&L chart "today" equity curve shows a deep drawdown (axis to about -$1600) that ends at +$0.50; the curve appears to include pre-archive history while header/realized show only post-restart values. Likely stale history from `/api/history/pnl` - worth a look.
3. Header POSITION notional disagrees with the Inventory panel: ETH header "+0.168 ETH ($351)" vs panel "+0.1681 ETH ($287)" (mid ~$1709 gives $287); at kill header $149 vs panel $213. Header appears to use a different/stale price.
4. Header FILLS and Fills Feed cap at 5000 while DB holds 5478+ ETH fills today (display cap, not data loss).
5. Kill switch is not persisted across restart (B4). Per code comment "Kill switch is one-way (section 8.3): no resume after KILL" - but a restart silently clears it; decision for gate G2.
6. Residual risk: kill was via REST (same handler the Kill button calls), not a UI click; the button/PIN modal itself was not driven here.
7. shot.py also rewrote live-fills-eth-1600.png; reverted with git checkout so only the BTC image changed.

Read: E:/Main/Dev/Rust/MarketMaking/CLAUDE.md (via system context), E:/Main/Dev/coding-brain/known-traps.md, E:/Main/Dev/coding-brain/skills/core/verification-before-completion/SKILL.md, crates/dashboard_api/src/rest_handlers.rs, docs/screenshots/live-fills-btc-1600.png, scratchpad shot.py/hb12.py/snap.py
