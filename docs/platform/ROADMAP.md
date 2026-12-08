# Platform roadmap (draft, 2026-12-07, revised after inventory)

Owner workflow (docs/platform/inventory/archive.md): manual order-flow scalping / intraday on Binance perps (ATAS, CScalp/Vataga, TradingView, TMM journal). The manual terminal is the owner's original goal, so it moves up. Paper only throughout.

| Phase | Scope | Reuses | Exit |
|---|---|---|---|
| F0 Blueprint | BLUEPRINT.md (layers, ADRs: Venue trait, Strategy plugin trait, fee/rebate model, Rust/Python plugin boundary), STRATEGIES.md catalog, FEES.md (~15 venues incl. VIP/MM rebate programs), knowledge/ skeleton, absorption plan, roadmap slides | inventory/*.md | owner approves blueprint + F1 scope |
| F1 Data + venues | Binance/Bybit/OKX perps (books, trades, OI, funding, liquidations), tier 2/3 spot (Gate, MEXC, KuCoin, Bitget), coin catalog by liquidity, fee/rebate tier presets in paper; quick win: rerun MM backtest/screener over venue x coin tier x fee tier (where does MM pay with rebates) | Indicator field list, Scalping Screener alert engine, existing recorder | perps data recorded; MM fee-tier matrix report |
| F2 Manual terminal v1 | DOM ladder (densities, icebergs, hotkeys, size presets, paper orders), footprint (delta, imbalances, POC, cluster search), CVD/OI/profile, tape filters, linked M1/M5/H1 charts, saved layouts, position calculator, daily loss lock, journal | archive.md feature list, `Ресурсы для трейдинга.xlsx` | owner trades paper by hand in it |
| F3 Strategy runtime | one plugin trait over live paper + backtest + A/B + dashboard; plugins: MM (current engine), grid (GridBot logic), pairs/basket (SAP stack, Kalman fix, exit_z fix), CVD divergence (owner's setup) | GridBot, SAP Screener | 4 plugins run through honest paper |
| F4 Lab | hypothesis form -> backtest -> validation (purged walk-forward, block bootstrap, deflated Sharpe with true trial count, PBO); owner's setups (density bounce, breakout, absorption, false breakout) as first hypotheses | mfv validation kit, Backtester condition framework; NOT the old validation code | strategy leaderboard with honest stats |
| F5 DEX + prediction | Hyperliquid venue, Uniswap v3 on real Swap/Mint/Burn events, Kalshi, Polymarket multi-day run with jump replay | S4 research, pm-bot | LP + prediction plugins |
| Later | options layer (Deribit: VRP, gamma scalping, Greeks), ML module (triple-barrier, meta-labeling) | Options APP spec, ML notebooks | - |

Always on: pm-bot keeps running; honest fees and "fills <= market volume" gate for every strategy.
Dropped: DCA, Crypto_Invest_backtester, Quality Factor, Japan equities, xgboost notebooks.
