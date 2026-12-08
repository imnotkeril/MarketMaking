# Platform inventory (2026-12-07)

Input for phase F0 (platform blueprint). Three read-only research passes over the owner's code, specs and archive.

| File | Scope | Key output |
|---|---|---|
| [code-projects.md](code-projects.md) | Dev/Projects/Trading Systems (non-MM), Dev/Projects/Research, notebooks | PORT / REFERENCE / SKIP per project, top reusable pieces with paths |
| [specs-knowledge.md](specs-knowledge.md) | Ideas/Applications (AlphaLab, Options, MM, FX, Trading & Research), coding-brain knowledge + specs, Archive, ChatGPT/Notion exports | Merged requirements by layer, strategy-family catalog, 27 quality flags, conflicts C1-C13 |
| [archive.md](archive.md) | E:/Main/Main/Папки/Трейдинг и крипта | Owner's manual workflow, terminal feature list, plugin-worthy systems, spreadsheets |

## Platform layers (owner vision, 2026-12-07)
1. Venues: CEX tier 1/2/3 spot + perps, DEX (Hyperliquid, Uniswap), prediction markets (Polymarket, Kalshi), later options (Deribit); per-venue fee/rebate tiers.
2. Data: coin catalog by liquidity, raw recorder (books, trades, funding, OI, liquidations), data-quality gate incl. clock sync.
3. Strategy runtime: one plugin trait; risk, honest paper, backtest, A/B, dashboard shared.
4. Manual terminal: DOM ladder + hotkeys, footprint/CVD/OI/profile, tape, linked multi-charts, screeners, risk tools, journal.
5. Research lab (AlphaLab merged): hypothesis -> backtest -> validation (purged walk-forward, deflated Sharpe, PBO).

## Headlines
- PORT: SAP pairs screener (cointegration stack; Kalman hedge needs scale fix), mfv validation kit, Scalping Screener alert engine, Backtester condition framework, GridBot grid logic (through honest paper).
- First directional plugin candidate: CVD divergence on BTC range bars (archive.md).
- Nothing existing covers DOM ladder, footprint, DEX, prediction markets, liquidation feed: build new.
- Do not reuse the owner's old validation code as is (vacuous permutation test, mis-scaled DSR, walk-forward leaks) - specs-knowledge.md section on quality flags.
- Security (owner action, not done by Claude): plaintext exchange keys in GridBot/config.yaml and in the archive `Полезное/` folder, wallet seed phrases in `Полезное/ФЕРМА.xlsx` - rotate keys, move secrets to an encrypted store.
