# Handoff
status: consumed
date: 2026-12-07
from-chat-tokens: 265000

## Goal
Turn the paper MM bot into one trading platform (owner vision 2026-12-07): 1 venues (CEX tier 1/2/3 spot+perps with fee/rebate tiers, DEX Hyperliquid/Uniswap, Polymarket/Kalshi, options later), 2 data, 3 strategy plugin runtime ("drop in a bot"), 4 manual terminal (DOM ladder + footprint like ATAS/CScalp), 5 research lab (AlphaLab merged). Skill, not profit; paper only.

## State
- Done: product presentation (20 slides) https://claude.ai/artifact/Ax1XLrzeJ6Dqwrai6zZ1oG (slug 50907a49-e1dc-4570-a24a-60704a96dbeb)
- Done: inventory of owner's code, specs and archive -> docs/platform/inventory/{README,code-projects,specs-knowledge,archive}.md
- Running: docker stack marketmaking-* (bot, bot-btc, pm-bot, arb-bot, screener, dashboard :3300, timescaledb, redis), paper
- Branch/commit: develop, 2 commits ahead of origin (not pushed), tree clean

## Decisions
- Owner approved phase F0 = platform blueprint before any new code ("делай 0") - 2026-12-07
- Roadmap revised after inventory (docs/platform/ROADMAP.md, draft): F0 blueprint -> F1 data + venues (perps OI/funding/liquidations, tier 2/3, fee/rebate tiers, MM fee-tier matrix) -> F2 manual terminal v1 (owner's ATAS/CScalp workflow, moved up) -> F3 strategy runtime (MM, grid, pairs, CVD divergence plugins) -> F4 lab (mfv validation) -> F5 DEX + prediction -> later options/ML
- Earlier verdict "MM does not pay" holds only for majors at retail fees; rebates/VIP, tier 2/3 venues and small coins are untested

## Next
1. Run `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --step architecture`, then write docs/platform/BLUEPRINT.md from docs/platform/inventory/*.md and docs/platform/ROADMAP.md: layers, ADRs (Venue trait, Strategy plugin trait, fee/rebate model, Python-vs-Rust plugin boundary), absorption plan of owner projects (PORT/REFERENCE/SKIP from code-projects.md)
2. Write docs/platform/STRATEGIES.md (catalog: idea, data, venue needs, validation, source) and research a fee/rebate tier map for ~15 venues (Binance, Bybit, OKX, Bitget, KuCoin, Gate, MEXC, HTX, Coinbase, Kraken, Hyperliquid, dYdX, Deribit, Polymarket, Kalshi) -> docs/platform/FEES.md; create knowledge/ skeleton (one note per strategy family)
3. Append roadmap slides (F0-F5) to the presentation artifact: deck files under project/, reuse deck.css classes (card, cards grid3, table.tight, shot); own look Manrope/Inter/JetBrains Mono, navy #0E1526 + salmon #F2937A; then ask the owner to approve F1 scope

## Open questions
- Owner security actions: plaintext exchange keys in GridBot/config.yaml and archive `Полезное/` (+ wallet seed phrases in `ФЕРМА.xlsx`) - rotate / encrypt (owner only)
- Live page showed ETH daily loss 110% of the $300 limit while kill switch OFF and RUNNING - check daily-loss basis (fees included?) in risk/manager.rs
- Push develop? Merge PR #7, Telegram token (F-01), rotate dev password/PIN (SEC-1), delete scratch volumes mm-arb/mmscr + claude/s6-* branches

## Traps
- Cargo runs only in docker (rust:1-bookworm); one build at a time, PC gets CPU-bound
- Host clock 2.8 s behind exchanges - latency/data-age metrics skewed
- Owner's old validation code is buggy (vacuous permutation test, mis-scaled DSR, walk-forward leaks): see specs-knowledge.md quality flags, never reuse as is
- Headless screenshots of the dashboard: scratchpad CDP script, login via POST :8080/api/login then localStorage `mm_bot_jwt`

## Verify
- `git status -sb` (develop, clean)
- `docker ps --format "{{.Names}} {{.Status}}"` (8 marketmaking-* healthy)
- `ls docs/platform/inventory` (4 files)
