# Inventory: specs and knowledge folders for the trading platform

Scope: read-only sweep of the owner's spec and knowledge folders for requirements, strategy ideas and knowledge that fit the 5-layer
platform (L1 venues, L2 data, L3 strategy runtime, L4 manual terminal, L5 research lab; X = cross-cutting risk/infra/UI).
Everything below is a summary in my own words; no long passages and no secrets were copied. The only keys seen were
placeholder names in `.env.example` templates (not read for values).

Baseline already built (from `S4_SUMMARY.md`, `BOT_SUMMARY.md`): Rust paper MM on Binance/Coinbase/Kraken, signals (CumDelta, OFI,
momentum, vol accel), rule-based regime, risk gates, honest-fee paper profile, backtest-by-replay, A/B stand, recorders (Binance,
Coinbase, Kraken, Gate, Hyperliquid, Polymarket), research modules S4 (signals IC, arbitrage, long tail, Polymarket rewards, DEX/LVR),
screener and arb monitor (S6). Lesson of S4: fees decide the sign; simulators lie in the optimistic direction; only third-party money
(rewards, rebates, LP fees > LVR) gave positives.

## 0. Source map and duplicates

Short names used in tags below.

| Tag | File(s) | Notes |
|---|---|---|
| AL | `Ideas/Applications/AlphaLab/ALPHALAB_SPEC.md` (2212 lines, EN) | Byte-identical copy in `coding-brain/specs/AlphaLab/`. Main spec for L5. |
| QP | `AlphaLab/quant_pipeline.md` | Identical to `specs/AlphaLab/quant_pipeline.md`, `guides/quant_platform/research_pipeline/quant_equity_stat_arb_production_pipeline.md` (+ an `.html` render). |
| DL | `AlphaLab/ТЗ_DataLayer.md` | Identical to `specs/AlphaLab/ТЗ_DataLayer.md` and `guides/.../data_layer/market_data_layer_tz.md`. |
| QL | `AlphaLab/QuantLab Pro ... (возможные улучшения 2).md` | Notion-derived ТЗ (backtest, param optimisation, health monitor, code principles). Overlaps AL; AL supersedes. 3 other AlphaLab notes are 350-470 byte stubs. |
| GQ | `coding-brain/knowledge/guides/quant_platform/*` (architecture, backtesting x2, data_layer x3, infrastructure, portfolio_risk x4, research_pipeline x3, strategies, visualization) | Identical (`diff -rq` clean) to `Archive/MD For coding agent/01_quant_platform/`. 15 md + 1 html. Python-first "quant portfolio" curriculum. |
| FX | `FX Trading APP/FX_Quant_Platform_TZ.md` | Identical to `specs/FX Trading APP/`. Out of platform scope by its own text (no crypto/HFT/ML). Reusable math only. |
| MMS | `MM APP/MM_BOT_SPEC (1).md` | Identical to `specs/MM APP/`. Original Python/CCXT ETH/USDC MM spec; superseded by Rust build + `MM_BOT_V2.md`. |
| MMC | `MM APP/Маркет-мейкинг — котирование, исполнение и риск.md` | Short digest (RU) + embedded chat on options MM. |
| OPT-TZ | `Options APP/Техническое задание Система алгоритмической торговли опционами.docx` | Identical copy in `coding-brain/specs/Options APP/`. Crypto options algo-trading ТЗ. |
| OPT-TERM | `Options APP/Терминал анализа опционов (...).md`, also `Archive/.../Трейдинг, опционы и бэктест/Терминал анализа опционов.md` | Near-duplicates (differ only in link lines). 1600-line UI wish list, equity-heavy. |
| OPT-CRY | `Options APP/Криптоопционы — модели, ...md`, also `D:/.../Готово/Криптоопционы ...md` | Near-duplicates (link lines differ). Models/hypotheses digest + chat. |
| CHAT-OPT | `D:/.../Количественный трейдинг/Алгоритмический трейдинг крипто опционами [6957d5af].md` | Source chat embedded in MMC and OPT-CRY. |
| ML1 | `Trading & Research/ML/ML-исследования в трейдинге.md` (+ source chat `Лучшие параметры для трейдинга [69380103]`, 92 KB) | Digest + full chat; methodology for feature/hypothesis discovery. |
| ML2 | `Trading & Research/ML/ml_pipeline_reference_v2.md` | Identical to `guides/.../ml_pipeline_financial_timeseries.md` and `specs/_etc/ML/ml_pipeline_reference_v2.md`. |
| ML3 | `Trading & Research/ML/TZ_Stock_ML.md` | Identical to `specs/_etc/ML/TZ_Stock_ML.md`. Equity XGBoost ТЗ. |
| SMC | `Trading & Research/Strategies/подробнее расписывай...md` | Identical to `specs/_etc/Smart money strat/`. Three ICT/SMC discretionary systems. |
| KC | `specs/_etc/Indicator/Описание стратегии Knife Catcher.docx` | Only in coding-brain/specs. Keltner "knife catcher". |
| INB | `coding-brain/knowledge/inbox/07_quant-trading/*.md` (8 notes + 3 screenshots) | Saved web posts (trend following, ATR filter, ORB, Polymarket x2, delta/straddle theory, A-S sim UI screenshot). Copies of Notion pages 48-55. |
| ARB | `D:/.../Трейдинг, опционы и бэктест/Арбитражный сканер.md` | Notion ТЗ (v1/v2 scanner). Unique. |
| VOL | `D:/.../Адаптивный индикатор волатильности.md` | Notion ТЗ for crypto vol indicator (code already in `Projects/Trading Systems/Indicator`). Only skimmed headings. |
| MAT | `D:/.../Материалы.md` | Index; says related code already exists in `Projects/Trading Systems`: Backtester, BacktestJP, Statistical Arbitrage Pairs Screener, Indicator, MarketMaking. Also seen there: DCA, GridBot, Scalping Screener Binance, Crypto_Invest_backtester (not in scope, worth a separate inventory). |

Other `coding-brain/specs/*` folders (Careers, JP Grammar, PM Tool, Portfolio, Real Estate, Skincare, Chiikawa wallet, Portfolio website) are
unrelated to trading; Fundamental Analysis ТЗ (docx) was not opened (equity fundamentals, out of scope).
`specs/` is a mirror of `Ideas/Applications` for the trading-related files, plus `_etc/` extras (Indicator, ML, Smart money) which Ideas keeps under `Trading & Research`.

Coverage gaps: none of the specs describe grid, DCA, LP/Uniswap, Hyperliquid, Kalshi, liquidation data, DOM ladder or footprint terminal
as a requirement. They exist only as one-line mentions (footprint/CVD in GQ strategies + viz; Polymarket only in INB posts).
Those layers must be specified from S4 findings and sibling projects, not from these specs.

## 1. Requirements (merged)

ID prefix: `R` = requirement. Layer: L1 venues, L2 data, L3 runtime, L4 terminal, L5 research lab, X cross-cutting.
"Status" compares with what S4/BOT summaries say exists: have / partial / new.

### 1.1 L1 Venues

| ID | Requirement | Source | Status / note |
|---|---|---|---|
| R01 | Venue abstraction with common client trait: REST+WS market data, orders, positions, fees, rate limits, reconnect, sequence/gap checks | AL 5.1 (`DataSource` trait), MMS 7, DL 6, GQ data_layer | partial (3 CEX WS exist; no trait for DEX/PM/options) |
| R02 | CEX coverage targets named in specs: Binance, Bybit, OKX (DL); Binance, Coinbase, Kraken (AL, MMS); KuCoin, Gate, Bitget, MEXC, Phemex, Bingx, Huobi (ARB) | DL 2, ARB, AL 4.3 | Binance/Coinbase/Kraken/Gate have; Bybit/OKX/MEXC new. Conflict: DL tier = Binance/Bybit/OKX, MMS tier = Binance/Coinbase/Kraken |
| R03 | Perp venues: funding, OI, basis, mark/index, liquidation data per exchange | DL 3.5, AL 9.1 (funding_rate_avg_7d, basis), ARB, OPT-TERM 2.4 (liq levels, long/short ratio) | partial |
| R04 | Options venue: Deribit primary (public chain, tickers, trades, IV), OKX/Bybit secondary; European cash-settled conventions stored per series (underlying, expiry, strike, type, settlement ccy, multiplier, forward source) | OPT-TZ 1.3/2.1, OPT-CRY "Данные и конвенции", GQ data_layer (Deribit feed), CHAT-OPT 1 | new |
| R05 | DEX venues: Hyperliquid (perp book/bbo), Uniswap/Sushi/1inch pools (swap/mint/burn, slippage, gas), Drift, Bluefin, Paradex | ARB V2, S4-D01 | Hyperliquid recorder have; Uniswap partial; others new |
| R06 | Prediction markets: Polymarket (series markets with different expiry, rewards, resolution), Kalshi absent from all specs | INB (calendar-spread post, insider detector) | Polymarket partial; Kalshi new, no spec |
| R07 | FX / equities / futures sources (Oanda/FXCM, Polygon/Alpaca, IB/Databento, FRED) | AL 4.3, FX 3, GQ | Out of crypto platform scope; keep only the DataSource trait shape so they can be added later |
| R08 | Per-venue fee/tier model and maker-rebate awareness as first-class config (spec says orders post-only to earn rebates) | MMS FR-OR-01; confirmed critical by S4 | partial (honest-fee profile exists) |
| R09 | Venue health: WS latency moving average, pause routing on spike (>200 ms in MMS), stale-data guard (>500 ms no L2 update => cancel all) | MMS FR-OR-03, FR-Q-06 | have (verify thresholds) |

### 1.2 L2 Data

| ID | Requirement | Source | Status / note |
|---|---|---|---|
| R10 | Coin catalog ranked by liquidity (24h volume, spread, depth, OI) per venue; universe selection and daily refresh | GQ infrastructure (universe_selection), ARB, S6 screener | partial (screener exists) |
| R11 | Recorder for raw events (L2 book, trades, tickers, funding, OI, liquidations) for replay; raw kept so results are reproducible | MMC "Market data", AL 5, DL 7-8, OPT-CRY | have for books/trades; funding/OI/liquidations new |
| R12 | Four data levels L1 EOD, L2 intraday, L3 order book, L3.5 derived micro (CVD, delta, tape speed, OI change, volume clusters) | GQ architecture ("4 уровня данных"), GQ data_layer | partial |
| R13 | Storage tiers: hot (Redis, current state), warm (TimescaleDB), cold (Parquet / S3), hash-keyed cache | AL 5.4, OPT-TZ 2.1.3, DL 8 | have TimescaleDB+Redis; Parquet cold tier new |
| R14 | Backfill manager (REST history, incremental update, gap fill) separate from live WS manager | DL 7, GQ data_layer "Incremental Update" | partial |
| R15 | Data quality gate before any backtest: gap detection, outlier (>5 sigma) spike, volume anomalies, survivorship warning, strict timestamp alignment | AL 5.5, GQ data_layer | partial; S4 found clock skew 2.8 s -> make a clock-sync check a gate |
| R16 | Alternative bars: volume, dollar, tick bars besides time bars | AL 5.2 | new |
| R17 | Options snapshots: bid/ask, trades, underlying, age of quote, IV and premium stored together; keep out-of-liquid-zone observations and IV-solve failures for diagnostics | OPT-CRY | new |
| R18 | Funding-rate adjustment and perp specifics in the normaliser (funding in PnL, basis) | AL 5.3 | partial |
| R19 | On-chain and flow data for the crypto dashboard: exchange net flows, whale transfers, DeFi TVL, gas | OPT-TERM 2.4, VOL | new, low priority |
| R20 | Serving layer: consumers (terminal, backtester, strategies) only read via pub/sub + query API, never raw connectors | DL 1, 10 | partial |

### 1.3 L3 Strategy runtime

| ID | Requirement | Source | Status / note |
|---|---|---|---|
| R21 | Unified `Strategy` interface: signals/positions, parameter space, name, category (MeanReversion, Momentum, StatArb, Macro, HFT/Micro, ML, OptionsVol, Custom); same result format regardless of strategy | AL 6.1/6.3, GQ architecture | new (bot_core is MM-specific) |
| R22 | Two engines behind one interface: vectorised (daily/hourly) and event-driven/tick (queue position, latency, cancel lag, partial fills) | AL 6.4/6.5, GQ backtester ("нужны оба") | partial (replay engine is event-driven) |
| R23 | Paper venue with honest fills: queue position, latency, partial fills, real fees, "touch is not a fill"; fills never exceed market volume | MMC, AL 6.5, S4 lessons | have honest profile; explicit sanity checks recommended |
| R24 | Per-strategy and portfolio risk gates before order submit: position cap incl. resting orders, price collar, order rate, daily loss, max drawdown, persisted kill, reduce-only | MMS 2.4, GQ risk, existing bot | have for MM; must become strategy-agnostic |
| R25 | Risk layering: trade level (stops, sizing), strategy level (caps, correlation), portfolio level (vol target, DD triggers, leverage) | GQ risk, GQ portfolio playbook | partial |
| R26 | Drawdown ladder: reduce risk 25%/50% at 10%/15% DD, stop new positions at 20%, risk-off at 25%, recover gradually | GQ portfolio playbook 1.2 | new (differs from MMS 12% daily / 18% DD; see conflicts) |
| R27 | Position sizing menu: fixed fractional, vol target, risk parity/budget, fractional Kelly (capped), liquidity cap (5-10% ADV, use OI for derivatives) | AL 6.2, GQ risk/playbook | new |
| R28 | Regime filter that scales exposure (not on/off) with asymmetric entry/exit and hysteresis; judged by portfolio Sharpe/DD impact, not accuracy | GQ regime_filter, GQ playbook 2.2 | partial (rule-based regime exists for MM) |
| R29 | A/B and A/A testing of variants with noise-floor bar (> 0.3 bps vs identical copy in current practice) | BOT_SUMMARY; AL 8 | have |
| R30 | Hedging engine: delta hedge via perp with funding as carry cost, threshold vs continuous hedging, hedge cost vs residual risk | MMC, CHAT-OPT 3.3, OPT-TZ 2.3.4 | new |
| R31 | Reconciliation: local vs venue orders/positions after disconnect, orphan-order cancel, resume only after sync, stop reason logged | MMC, MMS FR-OR-04/05 | have for paper; must be real for live gates G0-G11 |
| R32 | P&L decomposition that sums to actual total: spread capture, inventory revaluation, hedge, fees, funding; markout at several horizons | MMC, MMS FR-PL-03 | have (markouts, attribution) |
| R33 | Strategy lifecycle states CANDIDATE / APPROVED / ACTIVE / RETIRED, tags, notes, stored result | AL 7.3, QP 07-08 | new |
| R34 | Plugin/custom strategy in a sandbox (subprocess, no FS, timeout) | AL 7.2, AL S-02/S-04 | new (for Rust runtime consider WASM or out-of-process worker) |
| R35 | Alpha decay monitor on live strategies (rolling IC/Sharpe, CUSUM, change-point), auto-reduce weight rather than hard off | QP 08, QL 11.3.1 | new |
| R36 | Capacity model and transaction-cost model (sqrt impact, Almgren-Chriss) per strategy | QP 15/17, AL 6.2 | new |

### 1.4 L4 Manual terminal

| ID | Requirement | Source | Status / note |
|---|---|---|---|
| R37 | Read-only live panels (print chart, cumulative delta, trade-size histogram, book heatmap, tape, P&L, inventory/risk, quotes, regime, fills, alerts), <= 250 ms refresh for price panels | MMS 2.7 | have |
| R38 | DOM/ladder, footprint (absorption, delta divergence, high-volume nodes), CVD charts | GQ strategies 7, GQ viz 4-5 | new; only sketched in matplotlib, no UI spec. Note MMS FR-UI-03 says dashboard is read-only; manual trading contradicts it, so a separate permission/confirm model is required |
| R39 | Open interest, funding, liquidation levels, long/short ratio views | OPT-TERM 2.4, VOL 3.8 | new |
| R40 | Options views: chain, IV surface/smile, Greeks calculator and heat maps, GEX/strike distribution, put/call ratio, max pain, scenario P&L (spot x IV) | OPT-TERM 3, OPT-CRY, OPT-TZ 2.6 | new |
| R41 | Alerts (stale data, link loss, unreconciled orders, margin, limits) next to service status on the dashboard | MMC, MMS 12.6 | partial (Telegram token pending) |
| R42 | Widget/drag-drop dashboards, saved layouts, progressive disclosure, light/dark, accessible colour | OPT-TERM 1.1, OPT-TZ 4 | new, defer |

### 1.5 L5 Research lab

| ID | Requirement | Source | Status / note |
|---|---|---|---|
| R43 | Hypothesis form -> data spec -> signal logic -> parameter ranges, stored with the result | AL 8.4, ML1 "Зафиксировать гипотезу до контрольной проверки" | new |
| R44 | Pipeline: generate -> fast IS pre-filter -> full IS/OOS with costs and stress -> correlation filter -> overfitting detector -> approved pool | AL 8.1 | new (see flags F1-F4 before copying thresholds) |
| R45 | Parameter optimisation: Bayesian (GP+EI) default, genetic for big spaces; parallel via Rayon | AL 8.2 | new |
| R46 | Alpha expression DSL (rank, zscore, delay, ts_corr, decay_linear, neutralise) with genetic programming search, IC > 0.02 gate | AL 8.3, QP 04 | new, optional |
| R47 | Factor analytics: IC, IR, decay by horizon, quintile spread, correlation matrix, regime stability | AL 9.2, QP 06, FX 2.5 | partial (S4-S01 IC heatmap exists) |
| R48 | Validation toolkit: walk-forward with embargo/purge, deflated Sharpe or haircut Sharpe with true trial count, probability of backtest overfitting, parameter-sensitivity heatmaps, block bootstrap, stress periods | AL 2.2/20.2, GQ strategy_validation, FX 5.3, ML1 | new; reference code in GQ/FX is buggy, see F1-F5 |
| R49 | Result record: IS/OOS/full stats, by regime/year/month, trades, equity, correlation to other strategies, cost breakdown (gross, commission, slippage, net) | AL 6.6 | partial |
| R50 | Stress scenario library (crypto: 2020-03, 2022-05 Luna, 2022-11 FTX, Aug 2024; spec lists equity episodes) | AL 6.7 | new; adapt list to crypto |
| R51 | Portfolio construction on top of approved strategies: equal weight baseline, risk parity/ERC, HRP, max Sharpe, Kelly, CVaR; constraints (max weight, correlation, category cap); marginal Sharpe; what-if sliders | AL 10, GQ portfolio_optimization, FX 4 | new |
| R52 | Regime detection models (HMM 2-6 states, vol-based) as labels for conditional performance, with walk-forward validation across lookbacks | AL 9.3, GQ regime, FX 3 | partial |
| R53 | ML workflow: time-ordered split, purge overlapping targets, nested tuning inside train windows, permutation/SHAP importance on holdout, unseen-asset transfer test, forecast metrics vs strategy-after-cost metrics kept separate | ML1, ML2, ML3 | new |
| R54 | Job system: queue (Redis), progress via WS, cancel, rate limit (10 backtests/user/min), reproducible run config hash | AL 13.2/17/18 | new |
| R55 | Performance targets: 1y daily backtest < 10 ms, 1000 strategies < 5 min on 16 cores, tick day < 500 ms | AL 19 | targets only; unrealistic claims unverified |

### 1.6 X Cross-cutting

| ID | Requirement | Source | Status / note |
|---|---|---|---|
| R56 | One Cargo workspace; shared core (types, venues, math, orderbook) used by live runtime and by research/backtest, no duplicate fill logic | AL appendix, S4 next idea 5 (one fill-rule spec shared by Python replay and Rust venue) | partial (shared_core exists; Python replay duplicates) |
| R57 | Decimal arithmetic for money, no floats in accounting | MMS 9.6 | have (rust_decimal) |
| R58 | Observability: structured logs, Prometheus metrics, alert rules, post-mortem notebook per session | MMS 12 | partial |
| R59 | Secrets only in env, key permission per venue (no withdraw), auth on API, rate limit; audit log of config changes and trades | MMS 11, AL 17, OPT-TZ 5 | partial; relevant before any live gate |
| R60 | Test pyramid incl. property tests for risk limits, backtester correctness tests (no look-ahead test, known-answer tests), coverage floors | MMS 10, AL 16 | have partly |
| R61 | Config via YAML + env, strategy configs separate from universe and settings | GQ infrastructure | have |

### 1.7 Conflicts and duplicates between specs

| # | Conflict | Specs | Suggested resolution |
|---|---|---|---|
| C1 | Stack: Python+CCXT-Pro (MMS), Python/C++/FastAPI/K8s microservices (OPT-TZ), Rust+PyO3 (AL), Streamlit (FX, ARB V1) | MMS, OPT-TZ, AL, FX | Rust workspace is already built and AL is consistent with it; keep Python for research only |
| C2 | AL says "not live trading, that is MM Bot" but also wants strategies promoted to ACTIVE_IN_PORTFOLIO and a funding arb strategy | AL 1.2 vs 7.3 | Platform merges both: lab produces candidates, runtime runs them |
| C3 | MMS scope-out: no backtesting engine, no derivatives hedging, no DEX; later work added backtest, Hyperliquid, Uniswap | MMS 1.4 | MMS is stale for these |
| C4 | MMS dashboard read-only (FR-UI-03) vs manual trading terminal (layer 4) | MMS vs platform brief | Add separate trade-ticket path with confirm, paper first |
| C5 | MMS instrument ETH/USDC, 0.65 ETH size, +-2 ETH inventory; built bot uses ETH/USDT and BTC/USDT | MMS vs BOT_SUMMARY | MMS numbers are placeholders |
| C6 | IS/OOS thresholds disagree: OOS/IS >= 0.7 acceptable, >0.9 excellent (AL 2.2); IS/OOS Sharpe ratio ~1.5-2.0 is good, >3 overfit, checklist says <2.0 (GQ validation); degradation <30% good (same file, equals ratio < 1.43); WF "IS>1.0, OOS>0.5" (QP 06) | AL, GQ, QP | Use one rule: report OOS/IS and DSR/PBO; do not hard-code a ratio |
| C7 | Kelly: half Kelly recommended (GQ risk) vs quarter Kelly standard (GQ playbook) vs f*/2 or f*/4 (AL) | GQ x2, AL | Cap at quarter Kelly default, config knob |
| C8 | Regime filter "switches strategies on/off" (playbook diagram) vs "scales, never on/off" (same doc, regime playbook) | GQ | Scaling wins (stated reason: transition cost) |
| C9 | Drawdown limits: MMS daily loss 12%, DD 18%; playbook ladder 10/15/20/25%; FX config unspecified | MMS vs GQ | Per-strategy and portfolio levels differ; do not reuse MMS defaults (12% daily loss is huge) |
| C10 | Correlation threshold between strategies: reject at > 0.3 (AL, QP) vs treat as one position at > 0.8 (GQ playbook) | AL vs GQ | Different purposes (admission vs risk aggregation); keep both |
| C11 | Venue priority: Binance->Coinbase->Kraken (MMS) vs Binance/Bybit/OKX (DL) vs 10+ exchanges (ARB) | | Driven by liquidity catalog (R10) not by a fixed list |
| C12 | FX spec forbids crypto, ML, HFT; AL and ML specs embrace them | FX vs AL/ML | FX is a separate product; reuse maths only |
| C13 | Dashboard pages: AL Next.js 9 pages (Overview, Research, Builder, Batch backtest, Discovery, Factor Lab, Portfolio, Library, Settings) vs OPT-TERM 7+ sections | AL 12 vs OPT-TERM | AL's page set is the lab skeleton; OPT-TERM is options-only wish list |
| Dup | Exact duplicates: AL, QP, DL, FX, MMS, SMC, ML2, ML3 exist in 2-3 places (see section 0). Near-duplicate: OPT-TERM, OPT-CRY (link lines only). Strategy chat CHAT-OPT is embedded in MMC and OPT-CRY. | | Treat `Ideas/Applications` as master; `coding-brain/specs` mirror; `guides/quant_platform` == Archive |

## 2. Strategy catalog

Columns: core idea / data / venues / validation notes / source. "Fit" = how well it matches current platform evidence (S4/BOT).

### 2.1 Market making and quoting

| Strategy | Core idea | Data | Venue needs | Validation notes | Source |
|---|---|---|---|---|---|
| Spot MM (Avellaneda-Stoikov / skewed quoting) | Two-sided quotes around fair value, reservation price shifted by inventory, spread from vol and fill intensity | L2 book, trades, own fills, fees | CEX with maker rebates or low fee | Fee tier decides sign (S4). Queue-aware fills mandatory. A-S has parameters (gamma, kappa, sigma, T) never tuned on data (open task S3-T01) | GQ strategies 6, MMS, INB (A-S sim UI screenshot only) |
| Microstructure signals for quoting | OFI, CumDelta, momentum, vol acceleration, large prints drive skew/widening | L2 + trades | same | IC 0.24 at 1 s but 0.1-0.56 bps capture (S4-S01); toxicity-adaptive spread did not beat noise floor | MMS 2.3, AL 7.1 HFT family |
| Long-tail MM | Wide spreads on illiquid coins | L2/trades per coin, markout | Gate, MEXC | Measured markout per coin beats quoted spread as criterion; only MEME positive at 10 bps fee | S4-L01 (baseline), S6 screener |
| Polymarket rewards MM | Liquidity rewards pay quoting near mid | PM book, reward pools, resolution calendar | Polymarket CLOB | $4-18/day per ~$600 on $500-1000/day pools, jump risk unmeasured | S4-P01; INB posts are about different PM strategies |
| Options MM | Quote vol surface, manage Greeks, hedge delta in perp, earn spread + VRP | Option chain, spot/perp, funding | Deribit (about 90% volume per chat; verify), OKX, Bybit | Needs queue/latency/partial-fill sim and hedge cost; no evidence in S4 | CHAT-OPT, MMC, OPT-TZ |
| LP market making (Uniswap v3) | Provide concentrated liquidity, fee income vs LVR | Swap/Mint/Burn logs, pool liquidity | EVM archive/subgraph | LVR ~ sigma^2/8 predictable, fee share hard (S4-D01). Not in any spec | S4 only |

### 2.2 Arbitrage and carry

| Strategy | Core idea | Data | Venue needs | Validation notes | Source |
|---|---|---|---|---|---|
| Cross-exchange spot arb | Buy cheap venue, sell dear venue net of fees and withdrawal | Multi-venue books, fees, withdrawal limits | 5-10 CEX | S4-A01: gaps 0.3-1.2 bps vs 57-130 bps round trip; pre-funded inventory needed | ARB V1, S4 |
| Triangular arb | Cycle A->B->C->A on one venue | Single-venue books | CEX spot | Fees per leg kill it for retail; no evidence run | ARB V1 |
| Funding-rate arb / basis (cash-and-carry) | Long spot/short perp, or long/short perps across venues, collect funding | funding history, basis, borrow/margin | CEX perps | Net 1-3.5% APR after costs (S4-A01) ~ cash yield. AL FundingArb template | ARB V1, AL 7.1, S4, GQ playbook 5.1 |
| Put-call parity arb | C + K e^-rT = P + S violations, hedged | option bid/ask, spot, rates | Deribit | Threshold must exceed fees+margin; capture "80% of opportunities" in OPT-TZ is not a testable target | OPT-TZ 2.3.1 |
| Calendar/vol-surface arb | Rich vs model IV; term-structure anomalies | chain, calibrated surface | Deribit | Model-vs-market gaps often reflect liquidity; check static arbitrage separately | OPT-TZ 2.3.2-3, OPT-CRY |
| Cross-exchange option arb | Same option, different IV | multi-venue chains | Deribit/OKX/Bybit | Convention mismatch, latency, margin fragmentation | OPT-CRY, CHAT-OPT 4.4 |
| DEX/CEX and DeFi arb | Price gaps incl. gas, slippage; flash-crash and exploit hunters, mempool front-run monitor | DEX pools, mempool | EVM | Ethically and operationally risky (front-run); no data in S4 | ARB V2 |
| Cross-exchange cross-pair graph arb | Best chain across venues and pairs | many books | many CEX | Latency dominated | ARB V2 |
| Polymarket calendar spread | Same event, different expiry: short front, long back | PM series prices | Polymarket | Claims "$200/day" unverified; relative value, capital locked; see F13 | INB (How to Harvest) |
| Polymarket "insider" copy | Detect wallets with abnormal timing and copy | on-chain PM fills | Polymarket | Marketing-style post; see F14 | INB |

### 2.3 Statistical arbitrage and pairs

| Strategy | Core idea | Data | Venue needs | Validation notes | Source |
|---|---|---|---|---|---|
| Pairs trading (cointegration) | Z-score of spread, half-life filter 5-60 d, Engle-Granger/Johansen | daily/intraday prices | any liquid spot/perp | Reference code has bugs (F6). Multiple-testing across all pairs not corrected | GQ strategies 1, AL 7.1, ARB V2 |
| Basket / PCA-residual stat arb | Trade residuals vs factors or a basket (BTC-ETH-SOL) | prices, factors | perps | Need neutrality and capacity model | QP 05-12, ARB V2, AL (StatArbitrageETF) |
| Stat-arb with ML | LSTM/GRU spread forecast, Isolation Forest anomalies, XGBoost pair ranking | spread history, features | | High overfit risk, see F10 | ARB V2 |

### 2.4 Directional, trend, momentum, factor

| Strategy | Core idea | Data | Venue needs | Validation notes | Source |
|---|---|---|---|---|---|
| Trend following (MA cross, Donchian/Keltner breakout, TSMOM) | Ride trends, vol-scaled sizing, trailing stops | daily/hourly OHLC | any | INB industry-breakout paper: 18% since 1926 but ETF era Sharpe 0.61 vs 0.59 (no clear edge post-2005). GQ MA example has sizing and look-ahead pitfalls (F7) | GQ strategies 3, INB, AL 7.1 |
| Cross-sectional momentum / factor L/S | Rank by 12-1 momentum, low-vol, value, quality; long top/short bottom | universe panel | many liquid coins | Crypto momentum template exists; survivorship (delisted coins) is the main risk | GQ strategies 2, AL 7.1/9.1, FX 2 |
| Macro liquidity | Net liquidity (Fed BS - RRP - TGA) -> risk-on/off | FRED weekly | any | Publication-lag look-ahead (F8) | GQ strategies 4 |
| FX factors (carry, CSM/TSM, PPP value, vol) | IC/ICIR weighted composite, ERC portfolio, DCC-GARCH | FX spot, rates | FX | Out of scope; reusable factor math | FX 2-4 |
| Opening range breakout (ORB) | First 15-60 min range break, VWAP filter | intraday | equity index futures | 15-year backtest claim unverified; session concept weak in 24/7 crypto (use UTC session opens) | INB (Here is a profitable...) |
| ATR-expansion filter / swing breakout | Trade only when fast ATR > slow ATR; swing = 1 ATR | OHLC | futures | Claimed GC: 1454 trades PF 1.48 Sharpe 1.04 over 21.7 y, screenshot-only, no OOS | INB |
| Knife catcher (mean reversion) | Buy at Keltner 3/4/5 ATR below EMA20, scale in up to 2 more, partial TPs to upper bands | OHLC | spot/perps | Averaging down, 5% per entry; see F12 | KC |
| ICT Silver Bullet | Liquidity sweep in time window, BOS + imbalance, limit entry on FVG retest | 1 m, 15 m | indices | Discretionary; see F11 | SMC 1 |
| 1H/3m fractal raid | 1H fractal raid then 3 m first-fractal BOS, one trade per day, no BE | 1H, 3 m | FX | Same | SMC 2 |
| 30m order-flow (OF) | Two confirmations form flow; strong/weak/protected liquidity; strict 1% risk, RR 1.5-2.5 | 30 m | FX/crypto/metals | Most rule-based of the three; codifiable but "imbalance" definitions need exact specs | SMC 3 |
| Orderflow CVD strategy | z-score of CVD + tape speed + OI rising | trades, OI | perps | Feasible with recorded data; z-score of cumulative series flaw (F9) | GQ strategies 7, AL 7.1 (CumDeltaReversal, OFI alpha) |
| Smart money / wallet following | PM insider detector, whale transfers | on-chain | | See F14 | INB, OPT-TERM 4.5 |

### 2.5 Volatility and options

| Strategy | Core idea | Data | Venue needs | Validation notes | Source |
|---|---|---|---|---|---|
| Volatility carry / VRP | Sell IV above RV with delta hedge; theta income, vega/gamma tail risk | IV, RV, perp for hedge | Deribit | "IV systematically > RV" is a premise to test per period; short-vol tails not shown in Sharpe | GQ strategies 5, AL (VolatilityRiskPremium), CHAT-OPT 4.1 |
| Long vol / gamma scalping | Long options, rebalance delta, win when RV > IV; stop when RV drops | chain, intraday spot | Deribit | Hedge frequency vs fees; funding cost on perp hedge | OPT-TZ 2.3.4, CHAT-OPT |
| Straddle/strangle event trades | Buy/sell premium around FOMC, CPI, ETF news | chain, calendar | Deribit | Fair straddle ~ 0.8 sigma sqrt(T) of spot, loses ~58% of time at zero expectancy (INB note) | INB (Straddles), CHAT-OPT |
| Skew trading | Risk reversals, wing mean reversion | smile by delta | Deribit | Compare constant-delta, liquid strikes only | OPT-CRY, CHAT-OPT 4.2 |
| Term-structure / calendar spreads | Roll-down, IV front vs back | chain | Deribit | Event calendar effects | CHAT-OPT 4.3, OPT-TZ 2.3.3 |
| Dispersion | Index vol vs component vol | multi-asset options | Deribit has few | Needs correlation model; thin in crypto | OPT-TZ 2.3.5 |
| IV surface models | SVI/SSVI/SABR, Heston, local vol, rough vol, jumps | quotes | | Calibration stability and arbitrage-free checks | OPT-CRY table, OPT-TZ 2.2 |
| Vol forecasting | EGARCH/GJR/TGARCH, realised-vol ML, adaptive KAMA-based vol indicator | returns, flows | | Compare against naive RV baseline | OPT-TZ 2.2.2, OPT-CRY, VOL |
| 0DTE and GEX screens | Gamma exposure maps, unusual flow | options OI/flow | equities mostly; Deribit OI for crypto GEX | Equity-centric items (dark pool, Q-score) not transferable | OPT-TERM 3-4, 7 |

### 2.6 ML, HFT/scalping, other

| Strategy | Core idea | Data | Venue needs | Validation notes | Source |
|---|---|---|---|---|---|
| ML alpha (GBM, RF, LSTM, HMM switching) | Features -> forward return/direction; XGBoost/LightGBM workhorse | OHLC, micro, macro | | Needs purged CV; see F15-F16 | AL 7.1, ML1-3, QP 05 |
| Microstructure HFT/scalping | OFI, VWAP reversion, aggressor imbalance at tick horizon | L2, trades | co-located low latency | Retail latency and fees remove edge (S4-S01) | AL 7.1 HFT family |
| Binance-lead signal for other venues | Binance book imbalance/leads Coinbase/Kraken/HL | multi-venue L2 | | IC 0.30-0.35; captures 0.1-0.56 bps vs fees | S4 |
| Grid, DCA | Not in any spec in this scope (sibling projects `GridBot`, `DCA` exist) | | | Inventory separately | none |
| Basket/portfolio strategies | Risk parity, ERC, HRP over strategy returns | strategy returns | | Estimation error; equal weight is a strong baseline (AL says so) | AL 10, GQ optimisation |
| Tail hedges | BTC perp short (beta cut only), long puts/vol (true convexity) | | Deribit | Playbook correctly says perp short is not a tail hedge | GQ playbook 4 |
| Adaptive vol indicator | KAMA + weights, regime switching, fractals, IV and funding inputs | | | Code exists in `Projects/Trading Systems/Indicator` | VOL |

## 3. Knowledge worth keeping

- Costs and fills: fee tier > everything (S4); limit touch != fill; use FIFO queue, latency and cancel lag (AL 6.5, MMC). AL suggests fill probability 0.3-0.7 at touch: replace with a measured queue model.
- Straddle approximation 0.8 S sigma sqrt(T); delta is a hedge ratio not P(ITM), they diverge as vol or time grows (INB). Useful for the options terminal tooltips and expected-move widgets.
- Alpha economics: portfolio Sharpe ~ S sqrt(N) / sqrt(1 + (N-1) rho) (AL 2.1); orthogonality and capacity matter more than one great signal (QP, playbook VII).
- Regime filter: judge by portfolio impact; asymmetric confirm (fast risk-off, slow risk-on); average over several lookbacks (GQ regime).
- Vol targeting ranges (crypto 15-25%), risk-budget sizing, 5-10% ADV cap, derivatives use OI (GQ playbook).
- Realistic expectations: Sharpe 1.0 normal, 1.5 good, 2+ institutional; Sharpe 3+ rarely persists (GQ playbook VI). Useful as a sanity ceiling for lab results.
- ML hygiene: define decision time, point-in-time data, hypothesis fixed before holdout, purge overlapping targets, unseen-asset test, permutation importance on holdout, block bootstrap (ML1).
- Alpha library record fields (IS, OOS, correlation, decay half-life, capacity, status) and CUSUM/Kalman decay detection (QP 07-08).
- Viz set per strategy: pairs z-score/hedge ratio, factor quintiles, depth chart, CVD/footprint, IS vs OOS bars, sensitivity curves (GQ viz).

## 4. Quality flags

Severity: H = would produce wrong conclusions if copied; M = misleading or fragile; L = minor / wording.

| # | Sev | File | Problem | What to do |
|---|---|---|---|---|
| F1 | H | GQ `strategy_validation` 1 (permutation test) | It shuffles the return series and recomputes Sharpe/CAGR/Sortino. Those metrics do not depend on the order of returns, so every permuted value equals the real one; p-value is about 1 and the z-score divides by about 0 std. The test cannot reject or accept anything. | Permute the signal/positions against returns (or sign-flip, circular shift, block bootstrap of strategy returns, random-entry baselines). Add a unit test that fails if the null distribution has zero variance |
| F2 | H | same, 2 (deflated Sharpe) | Expected-max Sharpe `sr_star` ignores the variance of Sharpes across trials and is computed in annualised units then divided by sqrt(252); uses pandas excess kurtosis in a formula that expects raw kurtosis (`(kurt-1)/4` should use kurtosis, not excess); `n_trials` hard-coded to 50 in the report. | Re-implement from Bailey & Lopez de Prado with per-period Sharpe, trial-Sharpe variance and raw kurtosis; record true trial count in the run DB |
| F3 | H | same, 3 (walk-forward) | Train/test slices via label `.loc[a:b]` share the boundary day; signals for test are generated on the test slice only (indicator warm-up lost or NaN); bare `except: continue` hides failures; `is_oos_ratio` divides a mean daily return by a mean Sharpe (unit mismatch); no purge/embargo for overlapping targets. | Compute signals on train+test and cut, exclusive boundary, log failed runs, ratio of like units |
| F4 | M | same, 5 (overfitting_score) | Degradation thresholds disagree with AL and with the file's own docstring (C6); correlating IS and OOS returns of different periods is meaningless; truthiness bug (`if sharpe_degradation` false when 0.0). | Single definition, drop IS/OOS return correlation |
| F5 | H | AL 8.1/8.2 and 2.2 | OOS Sharpe is used as the genetic fitness and as a pipeline gate (OOS Sharpe > 0.8), then the same OOS is reported as unbiased. After thousands of candidates, the OOS set is selection-contaminated; "Monte Carlo permutation p < 0.05" has no multiple-testing correction; funnel shows a portfolio Sharpe 2.87 built from survivors. The spec does list DSR/PBO/CPCV only in the reading list, not in the pipeline. | Keep a final untouched holdout, fitness on IS or nested WF, DSR/PBO as gates, report portfolio Sharpe from forward OOS only |
| F6 | H | GQ strategies 1 (pairs) | `signal` is set to 0 where `abs(z) < exit_z` after being initialised to 0 and only +-1 beyond +-entry_z, so `ffill()` has nothing to fill: the position exists only while |z| > entry and exit_z never matters (no hysteresis). `half_life` OLS has no intercept. `coint` tested on every pair with a 0.05 cut and no correction. Rolling cov/var beta is not the cointegration vector. | State machine with entry/exit/stop, correct half-life, FDR control, fixed-hedge-ratio walk-forward |
| F7 | M | GQ backtester vectorised + trend following | Vector engine shifts weights by one bar but assumes fills at the same close the signal was computed on (optimistic). ATR is a plain high-low rolling mean (no gap/true range). No funding or borrow costs for shorts. | Fill at next open/VWAP, true ATR, financing model |
| F8 | H | GQ backtester event-driven | Strategy sees the whole bar (incl. close) and market orders fill at the same bar's open: look-ahead. Limit orders fill fully when low touches the limit (no queue), the exact optimism S4 measured. `Position.update` does not update avg price on adds, mishandles shorts and flips through zero. | Fill on next event, queue model, rewrite position accounting with tests |
| F9 | M | GQ strategies 7 (orderflow) | z-score of a cumulative series (CVD) is non-stationary; the OI-rising confirmation is identical for longs and shorts. | Use delta (or CVD change) z-score; separate OI-direction logic |
| F10 | M | ARB V2, OPT-TZ | LSTM/GRU spread forecasts, DRL order execution, GAN stress scenarios, 10,000 updates/s and 500 orders/s targets, 99.9% uptime, K8s, GDPR for a solo paper project: scope inflation, no baseline-first rule. | Defer; require a naive baseline and an effect size before any ML component |
| F11 | M | SMC (ICT, 1H3m, 30m OF) | Discretionary price-action vocabulary (BOS, IMB, FTA, liquidity pools) with no precise definitions, no sample size or validation; "once stopped, day ends" rules and example trades chosen for RR; the Silver Bullet worked example is labelled Long while the described levels (sweep above equal highs, stop above) are a short. Silver Bullet windows are New York equity-index hours, not 24/7 crypto. | If codified, define each concept numerically, test on recorded data with costs, treat as hypotheses |
| F12 | M | KC (Knife Catcher) | Scales in at 3/4/5 ATR below EMA with 5% capital per entry, stop depends on level, TPs up to +5 ATR above the mean: martingale-like tail exposure; "pause after two losses" is an ad-hoc rule. | Test per-coin with realistic stops, check worst-case stack of 3 entries |
| F13 | M | INB Polymarket calendar spread | Claims $200/day with no data; treats PM "theta" like option decay, ignores that front and back are nested events with a monotonic price constraint (back >= front), fees and locked collateral. Worked example payoffs ok but the edge premise ("front is rich") is unmeasured. | Reproduce from S5-S6 recorded series first |
| F14 | H | INB Polymarket insider detector | Hype post (847k wallets, 73 "impossible" wallets, p about 1e-14, "copy the next position"). Multiple comparisons across wallets, survivorship and latency are ignored; looks like a promotion, not research. | Do not use as a spec; at most a hypothesis about timing anomalies with proper null |
| F15 | M | ML2 (reference code) | Chronological split uses label slices that include boundary rows (train_end appears in both train and valid); target `shift(-1)` with multi-step labels needs purge; cross-asset joins (SPY, VIX) rely on index alignment without lag. | Exclusive boundaries, purge/embargo, explicit as-of joins |
| F16 | M | ML3 | "Directional accuracy > 55% is statistically significant" and "win rate > 52% is enough" ignore sample size, payoff asymmetry and costs. | Replace with after-cost metrics and CIs |
| F17 | M | GQ regime playbook | "Overheated" funding threshold 0.01% per 8 h equals the default funding baseline on major venues, so it would trigger constantly; regime weights (35/30/20/15) and exposure map (100/70/40%) are unfitted constants. | Use deviation from the venue baseline, treat weights as hypotheses |
| F18 | M | FX 5.3 haircut Sharpe | Mixes per-period t-stat with annualised Sharpe in the haircut percentage; the "BHY" implementation is a Bonferroni-style cut divided by harmonic sum c(M), not a rank-based BHY procedure. | Use a library (Harvey-Liu method) with unit tests |
| F19 | L | FX 2.4 | Vol factor says high-vol currencies earn a premium, then defines the signal as short/long vol ratio where falling vol is attractive: logic is internally inconsistent. | Out of scope; drop |
| F20 | M | GQ data_layer (aggTrades via ccxt) | Pagination `since = last timestamp + 1` skips trades sharing the last millisecond; the Deribit example fetches only 50 instruments. Both silently lose data. | Paginate by trade id; full chain for options |
| F21 | L | AL 4.3, 6.7, 19 | Data coverage example 2019-2024, 12 assets; stress list is equity-era (2010, 2015, 2017 low vol) rather than crypto events; speed targets (10 ms/yr daily backtest) are unverified. | Adapt list; benchmark |
| F22 | L | CHAT-OPT / OPT-CRY | "Deribit about 90% of volume" and "top models with usage shares" are historical chat claims; the digest itself warns they are unverified. | Re-measure before relying on it |
| F23 | L | AL 6.5 | `fill_probability` 0.3-0.7 at touch is a made-up constant. | Calibrate on S4-H01 live fills |
| F24 | M | MMS defaults | Daily loss limit 12% and DD 18% of capital, +-2 ETH inventory on one pair: far too loose for any real-money gate. | Not applicable to paper, tighten before G-gates |
| F25 | L | OPT-TERM | 1600-line wish list copied from equity terminals (dark pool, insider, social sentiment, 150+ indicators, AI chatbot, 0DTE); only GEX, OI, funding, liquidation levels and IV/Greeks views apply to crypto. | Use sections 2.4, 3.x and 6.5 only |
| F26 | L | INB ATR/GC and ORB posts | Headline backtest numbers from screenshots/posts, no costs/OOS detail. | Do not treat as evidence |
| F27 | L | OPT-TZ 8.3 | Targets Sharpe >= 1.5 and MaxDD <= 10% "on historical backtest" for arbitrage strategies, and "80% of valid arb opportunities captured": result goals instead of acceptance tests, invites tuning. | Use process criteria (cost realism, DSR) |

## 5. Suggested use for the platform (pointers only)

- L5 (AlphaLab): take AL sections 5-10 and 12 as the skeleton; replace validation logic with corrected versions of F1-F5; add crypto stress list; reuse QP alpha-library fields.
- L3 runtime: AL Strategy trait + category enum; MMC checklist for reconcile/stop/resume; GQ risk ladder; keep honest-fill profile as default for every plugin.
- L2: DL as the data-layer outline (WS manager, backfill, storage, serving), adding OI, funding, liquidations, options chains.
- L4: only GQ viz/strategy notes for footprint/CVD and OPT-TERM crypto sections; no spec exists for DOM ladder.
- New strategy plugins with real evidence to start: funding/basis carry, Polymarket rewards MM, long-tail screener MM; options and DCA/grid need their own specs.
