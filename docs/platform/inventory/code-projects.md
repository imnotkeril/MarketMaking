# Inventory: code and research projects (platform input)

Date: 2026-12-07. Scope: 8 projects in `Trading Systems/`, 3 in `Research/`, 1 notebook tree, 1 KnowledgeVault note.
Method: read READMEs, docs (STATE/HANDOFF/AUDIT/REVIEW), key sources and notebook headings. Nothing was run or copied; no secrets read
(GridBot `config.yaml` and all `.env*` deliberately not opened).
Paths: `TS` = `E:/Main/Dev/Projects/Trading Systems`, `RS` = `E:/Main/Dev/Projects/Research`, `NB` = `RS/Notebooks`.
Layers: L1 venues, L2 data, L3 strategy runtime, L4 manual terminal, L5 research lab (AlphaLab).

## 1. Summary table

| # | Project | What it is | Stack | Maturity | Verdict | Target layer |
|---|---|---|---|---|---|---|
| 1 | TS/Statistical Arbitrage Pairs Screener | Binance perp pairs screener: cointegration, half-life, Hurst, net edge, Kalman live z, backtester, alerts, positions, data layer | Py 3.11, FastAPI, SQLAlchemy, statsmodels, ccxt; React+Vite+TS+Tailwind+Recharts | works (140 tests, 10 P1 fixed, demo on Vercel) | PORT (algorithms), REFERENCE (UI) | L3 pairs plugin, L5 stats, L2 |
| 2 | RS/Crypto Market Research (mfv-crypto-tail) | Marginal info value of price/on-chain/micro signals for tail-vol forecasting + PPO layer + L2 WS recorder | Py, PyTorch, SB3, pywt, ccxt; 182 tests | works (research, 3 phases done) | PORT (validation kit), REFERENCE (recorder) | L5, L2 |
| 3 | TS/Scalping Screener Binance | PySide6 desktop mover screener on all USDT-M perps (REST poll, rolling windows, alert rules) | Py 3.11, asyncio, aiohttp, PySide6 | works (93 tests, exe built; manual GUI check pending) | PORT (engine logic) | L2 scanner, L4 widget |
| 4 | TS/Backtester (Statistical Chart Analyzer) | Hypothesis tester: condition -> trigger/success series -> bootstrap CI + binomial test | Py, pandas, scipy, Streamlit | works (Stages 1-7, 80+ tests) | PORT (framework pattern) | L5 |
| 5 | TS/BacktestJP | Streamlit ML backtester on Nikkei: feature pipelines, hypothesis grid search, walk-forward, optimisers | Py, XGBoost/LightGBM, Streamlit, yfinance | partial (84 tests, UI tabs 4-6 unverified) | REFERENCE | L5 |
| 6 | TS/GridBot | Binance grid bot: standard/log/pivot/directional grids, paper broker, risk manager, GA/Bayes optimiser | Py 3.11, ccxt | partial (paper+backtest work; live only on mocks; 30 tests) | PORT (grid logic) | L3 grid plugin |
| 7 | TS/Indicator (Crypto Volatility Indicator) | 3-scale vol estimators, regimes, KAMA, GARCH, hybrid LSTM forecast, derivatives collector, Dash, REST/WS | Py, TF, Dash, Flask | partial (13 tests, synthetic data broken, live data unverified) | REFERENCE | L2, L5 |
| 8 | TS/DCA | SPY/AGG/GLD DCA research; 3 of 10 stages | Py | partial (127 tests, no backtest engine) | SKIP | - |
| 9 | TS/Crypto_Invest_backtester | One-file zone-accumulation + TP-ladder replay on Binance daily | Py | flawed (2 P0 look-ahead, QA RED) | SKIP | - |
| 10 | RS/Stock Prediction ML | XGBoost/LightGBM on SPY, Optuna, Dash | Py | works; honest acc ~45%, AUC ~0.60 | REFERENCE (leakage lessons) | L5 |
| 11 | RS/Quality Factor Portfolio | Fundamental quality score + Streamlit + quarterly backtest | Py, Streamlit | works (17 tests), equities only | SKIP | - |
| 12 | RS/Notebooks (all) | MSFT forecasting zoo ("MM models" = market models, NOT market making), XGBoost, portfolio optimisation, Japan strategies, ML pipeline reference, flash-crash notebook | Jupyter | mixed; mostly learning material | REFERENCE (3 pieces), rest SKIP | L5, L2 |
| 13 | KnowledgeVault/projects/mfv-crypto-tail.md | Session memory of project 2 | md | - | REFERENCE (traps list) | - |

## 2. Top 10 reusable pieces (ranked)

| # | Piece | Where | Target layer |
|---|---|---|---|
| 1 | Purged walk-forward CV (`purge = max(window-1, horizon)`), moving-block bootstrap CI, delta-CI on differences between variants | `RS/Crypto Market Research/src/mfv/models/bootstrap.py`, CV splitter (tests: `tests/test_cv_splits.py`, `tests/test_bootstrap.py`), `experiments/compare_variants.py` | L5 validation core |
| 2 | Cointegration stack: Engle-Granger both directions + Bonferroni, OU half-life, generalized Hurst, BH-FDR across candidate pairs, correlation clustering | `TS/Statistical Arbitrage Pairs Screener/backend/app/modules/screener/{cointegration,hurst,screener}.py`; formulas in `docs/RULES.md` | L3 pairs plugin, L5 |
| 3 | Kalman dynamic hedge ratio with innovation z-score (needs scale fix, see R-03) | `.../screener/kalman.py`, `intraday_monitor.py` | L3 pairs live signal |
| 4 | Net-edge-after-costs model (4 fills x (fee+slip) + funding over half-life) + composite score | `docs/RULES.md` sec 6-7, `screener.py::_test_pair` | L5, L3 pre-trade filter |
| 5 | Hypothesis framework: `BaseCondition` -> `ConditionResult(trigger, success, bars_to_success)` + registry + `StatisticsCalculator` (bootstrap CI, binomial test, min-sample guard) | `TS/Backtester/conditions/{base_condition,registry}.py`, `stats_engine/{calculator,tests}.py` | L5 hypothesis step |
| 6 | Sliding-window mover/alert engine: per-symbol deque, multi-rule windows, and/or combine, min-volume gate, cooldown, TTL; REST `ticker/price` + `ticker/24hr` poll with 429 backoff | `TS/Scalping Screener Binance/app/backend/{price_store,alert_engine,rest_feed}.py` | L2 scanner, L4 movers panel |
| 7 | Grid engine: level generation (uniform/log/pivot/directional), re-grid triggers (out of range, inactivity, vol change), vol-based sizing, GA/Bayes/grid optimisers | `TS/GridBot/core/grid.py`, `strategies/*.py`, `analysis/{volatility,backtesting}.py` | L3 grid plugin |
| 8 | Labelling and diagnostics recipes: triple-barrier, meta-labeling, vol-scaled 3-class, Brier + isotonic calibration, calibration gap | `NB/Optimization/ML/labels_and_meta_models/*.ipynb`, `basic_pipeline/{probability_diagnostics,full_diagnostics}.py`, `ml_pipeline_reference_v2.md` | L5 ML hypotheses |
| 9 | Flash-crash microstructure kit: CVD, market impact vs size, spread-from-OHLCV, roundtrip cost by size, cross-venue price/volume, liquidation simulation (ccxt: Binance, Bybit, OKX, Coinbase, Kraken) | `NB/crypto_flash_crash_analysis_full.ipynb` (9 metric functions) | L2 venue tiering, L4 |
| 10 | Order-book WS recorder: bar-aligned append-only day parquet + `_checkpoint.json` resume; the partial-book vs diff-stream bug lesson | `RS/Crypto Market Research/src/mfv/data/collectors/orderbook_ws.py` | L2 recorder pattern |

Honourable mentions: signal-quality metrics (IC, t-stat, directional accuracy, turnover and cost) in `NB/MM models/utils/signal_quality_metrics.py`;
derivatives collector (funding history, OI, basis, term structure) in `TS/Indicator/crypto_volatility_indicator/data/collectors/derivatives_data.py`;
vol estimators (Parkinson, Garman-Klass, GARCH) in `TS/Indicator/crypto_volatility_indicator/engine/volatility/`.

## 3. Project details

### 3.1 Statistical Arbitrage Pairs Screener (PORT)
Path: `TS/Statistical Arbitrage Pairs Screener`. Read: `README.md`, `docs/RULES.md` (15-section formula catalogue), `docs/REVIEW.md`, `docs/STATE.md`.
- Does: screens top-N Binance USDT perps by volume for cointegrated pairs (daily scan; hourly scan with BH-FDR); live Kalman z-score on 5m candles; backtester with rolling hedge ratio; position calculator; in-app alerts; session history; CSV/Excel export; optional Redis+Postgres market-data layer (`backend/app/data_layer`: ingestion, normalization, backfill, gap detector, serving).
- Reusable:
  - `modules/screener/cointegration.py` (EG both orientations, `p_adj = min(1, 2 p_min)`, discrete-OU half-life, rolling z with half-life window), `hurst.py`, `correlation.py`, `screener.py` (BH-FDR via statsmodels `multipletests`; average-linkage clustering on `1 - corr`).
  - `kalman.py`: state `[beta, alpha]` random walk, innovation z = e / sqrt(S).
  - Net edge: `gross = entry_z * spread_std`; costs `4*(fee+slip)` + funding over half-life; composite score weights 0.40 corr / 0.25 ADF / 0.15 Hurst / 0.20 net edge.
  - `modules/backtester/{backtester,metrics,strategy}.py`: rolling 90-bar OLS beta excluding the current bar, cost on entry/exit/rebalance, Sharpe(365), max DD, profit factor, Kelly, return/MAE.
  - `modules/calculator/position_calculator.py`: dollar-neutral / equal-dollar / long-A sizing.
  - `data_layer/backfill/{gap_detector,buffer,backfill_manager}.py`, `ingestion/websocket_manager.py` (reconnect backoff), `normalization/symbol_mapper.py`; universe builder `data_loader.py::get_top_assets` (perps only, quoteVolume, stablecoins and dated contracts skipped) is a seed for the coin catalog.
  - Frontend ideas (`frontend/src/components/`): `LiveMonitor`, `SpreadChart` (z-score with +-1/2/3 sigma bands), `CorrelationHeatmap`, `BacktestResults`, `PairsTable`, `PositionCalculator`. React/Tailwind/Recharts, not the platform's Next.js + lightweight-charts: copy layouts, not code.
- Known bugs/limits (`docs/REVIEW.md`; P1 all fixed with tests, re-verify when porting): forming-bar look-ahead R-01; z-window bound (w-1)/sqrt(w) for tiny half-life R-02; Kalman z not scale-invariant (absolute R and Q) R-03; backtester full-sample beta fallback R-07; inverted stop-loss R-08; same-close fills R-09; price cache without TTL R-10.
  Open P2: BH m shrunk by pre-filters R-11; composite score not comparable across runs R-13; forming 5m candle flicker R-14; survivorship bias R-19; mypy 77 errors. Alerts in-app only; live loop never started; FDR/clustering not reachable via API; data layer default SQLite breaks asyncpg; design review not done.
- Port: extract the statistics as a pure library (Python for the lab, Rust only if a live pairs plugin is built). A pairs plugin on perps needs a 2-leg paper venue, hedge rebalancing and funding accrual, none of which exist in the Rust bot yet.
- Arbitrage ideas doc: `Арбитражный сканер (возможные улучшения 2).md` (V1 cross-exchange spot, triangular, funding-rate arb; V2 DEX, options, ML stat-arb, flash-crash hunter). S4-A01 already measured cross gaps (0.3-1.2 bps vs 57-130 bps costs) and carry (1-3.5 % APR) as not worth it for a retail taker: build as monitors, not first strategies.

### 3.2 Crypto Market Research / mfv-crypto-tail (PORT validation kit)
Path: `RS/Crypto Market Research` (the vault note wrongly says `E:/Main/Dev/Новая папка`). Read: `README.md`, `docs/STATUS.md`, `docs/SPEC-phase3-signal-economics.md`.
- Does: 6 variants (price / on-chain / micro x time / wavelet-frequency features) -> LSTM quantile forecasts of realized-vol tails (pinball loss, monotone quantile head, SQF spline head) -> PPO risk-aware trading with a "buy the signal" action and signal cost.
- Findings: only micro-freq shows significant marginal value (delta tail-pinball -0.00026, CI [-0.00048, -0.00005]; micro was an OHLCV proxy); price-freq worse; SQF spline worse than the discrete head; PPO never learns to buy the signal; quantile calibration != policy usefulness; RL fold variance huge. A method demo, not alpha.
- Reusable (182 tests):
  - Purged walk-forward CV, block bootstrap, delta-CI (`models/bootstrap.py`, `experiments/compare_variants.py`).
  - Realized-vol targets (rolling std, Parkinson, Garman-Klass with negative-variance clip): `data/realized_vol.py`.
  - Causality test pattern: perturb the last row, assert earlier features unchanged (`tests/test_time_domain.py`, `test_frequency.py`).
  - Data: ccxt OHLCV append-only parquet cache (`ccxt_loader.py`), CoinMetrics community on-chain loader with +1 day availability shift (`onchain_loader.py`), monotonic-deadline rate limiter (`http_client.py`), DQ checks (`validate.py`).
  - `collectors/orderbook_ws.py`: Binance `@depth20@100ms` partial book -> per-bar spread/depth/imbalance/trade intensity, day-partitioned parquet, checkpoint resume. Only ~1 day recorded (`data/raw/orderbook/{BTC,ETH}/2026-07-09.parquet`). The platform's `md_book`/`md_trades` recorders are better; keep the pattern only.
  - RL env with signal-cost toggle and net-vs-gross accounting (`rl/env.py`) for a future "does the signal pay for itself" experiment.
- Traps recorded: daily on-chain ffill look-ahead; CoinMetrics fees/netflow moved to paid tier; wrong stream format made the live collector record nothing while fixture tests stayed green; Windows `time.sleep` granularity; `python -m experiments.foo` import root; detached Start-Process does not survive reboot.
- Port: AlphaLab validation module is the home. LSTM/PPO stack is heavy and shows no edge; port only if vol forecasting is wanted as an input to MM spread sizing (bot already has a vol-accel/regime signal).

### 3.3 Scalping Screener Binance (PORT logic)
Path: `TS/Scalping Screener Binance`. Read: `README.md`, `docs/STATE.md`, `docs/REVIEW.md` (R-01..R-18), spec `TZ_Binance_Futures_Screener.md`.
- Does: asyncio backend on its own thread feeds a Qt UI. Futures via REST polling (`/fapi/v1/ticker/price` every 1.5 s weight 2; `/ticker/24hr` every ~30 s weight 40); spot via `!ticker@arr` WS. Up to 3 rules (window, up/down %), and/or combine, min 24h volume, cooldown, TTL, black/whitelist; always-on-top frameless window, tray, sound, sparklines; click copies ticker, double click opens chart.
- Reusable: `price_store.py` (O(1) sliding window), `alert_engine.py` (rule combine; cooldown suppresses re-trigger but live-refreshes existing rows), `rest_feed.py` (exponential backoff on 429, volume refresh decoupled from price), `symbols.py` (`fapi exchangeInfo` USDT-M perpetual filter), `oi_poller.py` (`/fapi/v1/openInterest`).
- Limits: OI poller runs but does not affect alerts (R-13); 4096-sample deque silently shortens long windows (R-06); no socks5; Windows-only UI; no history DB and no evaluation of whether alerts predicted anything.
- Port: ~300 lines of logic map to a mover scanner on the shared market-data bus (L2) with a dashboard panel (L4). PySide6 UI is SKIP. Add "did the move continue?" markout statistics to make it a research tool.

### 3.4 Backtester / Statistical Chart Analyzer (PORT pattern)
Path: `TS/Backtester`. Read: `README.md`, `docs/STATE.md`, `docs/architecture.md` (ADR-001..013).
- Does: tests statements such as "how often does price return to the week open within N bars", "success rate after a Fibonacci retest", "volatility on macro-event days". Output: success rate, bootstrap 95% CI, exact binomial test vs p0, Shapiro normality, longest streaks, n >= 30 adequacy flag. Streamlit UI; ccxt Binance + yfinance loaders with cache and OHLCV validator.
- Reusable: `conditions/base_condition.py` (invariants: success subset of trigger, shared index), `registry.py`, `conditions/{week_open_return,fibonacci_test,macro_volatility}.py`, `features/{indicators,fibonacci}.py`, `stats_engine/*`, `core/{data_loader,data_validator,cache_manager}.py`.
- Limits: event study only (no costs, no PnL, no multiple-testing correction across conditions); week open = Monday 00:00 UTC; Fibonacci only single-bar impulses; Stage 8 (FRED events) not done; dashboard never viewed in a real browser; plan checkboxes unticked.
- Port: keep the interface (trigger series + success series + horizon) as the lightest AlphaLab hypothesis type; rebuild on recorder bars/trades with FDR across many hypotheses.

### 3.5 BacktestJP (REFERENCE)
Path: `TS/BacktestJP`. Read: `docs/STATE.md`, `docs/AUDIT_2026-10-24.md`, `NEW_FEATURES.md`, `OVERFITTING_FIX.md`.
- Does: Nikkei/yfinance ML backtester: feature pipelines (technical, momentum, volatility, volume, price-action incl. SMC and market structure, temporal, statistical), query builder for conditions, hypothesis grid search (`services/hypothesis_search.py`: target types x horizons x thresholds, `max_combinations` cap, backtest or probability mode), XGBoost trainer with 60/20/20 split, risk-parameter optimisers (`optimization/{grid_search,bayesian,walk_forward}.py`), CSV/XLSX/JSON/PDF export.
- Ideas worth keeping: capped hypothesis grid; validation-set-only backtest as default; train-vs-test accuracy gap as overfitting flag; `analysis/monte_carlo.py` trade-sequence resampling; `features/price_action/{market_structure,smc_patterns}.py`.
- Bugs/limits: `evaluation/bootstrap.py` is miscalibrated (resamples around the observed mean, one-sided p = mean(boot <= null); must be null-centred); no multiple-testing control over the hypothesis grid; daily equity only; UI tabs 4-6 verified statically only; yfinance sole source (owner decision open).
- Port: no code; reuse the product idea in AlphaLab with proper corrections.

### 3.6 GridBot (PORT grid logic)
Path: `TS/GridBot`. Read: `README.md`, `docs/STATE.md`, `docs/HANDOFF.md`, `docs/AUDIT_2026-10-24.md`.
- Does: ccxt Binance grid bot with modes paper / backtest / live (live needs `--confirm-live`; mainnet needs an env flag). Grids: standard (uniform), logarithmic, pivot (VWAP/MA/S-R pivot, rebuild), directional (long/short/neutral, trailing stops, trend confirmation). `BaseGrid` lifecycle start/pause/resume/stop/update. `GridBacktester` with genetic, Bayesian (GP expected improvement) and grid-search optimisers plus plots. Risk manager: daily drawdown pause, stop-loss exit, sizing, order checks. Error budget, orphan-order cleanup. Notifications module (email/Telegram) not wired.
- Reusable: level math and re-grid triggers (`core/grid.py::check_and_rebuild_grid`: price outside range by 5%, inactivity, volatility-ratio change), volatility-to-grid-params mapping (`analysis/volatility.py::get_recommended_grid_params`), per-level fill/replace logic, optimiser skeletons.
- Limits: paper fills matched on ticker price once per loop (no wicks, no queue); live only mocked; grid not restored after crash; ML predictor and S-R wiring dropped; web UI and DB never built; project `.venv` broken; `config.yaml` held real-looking exchange credentials in plaintext (owner must rotate; never open that file).
- Port: L3 grid plugin in Rust on the shared paper venue with queue-aware, fee-aware fills. Grid economics equal MM economics: expect negative edge at retail fees (S4 lesson 1), so ship it through the honest-paper + A/B harness, add inventory cap and trend stop (the known grid failure mode).

### 3.7 Indicator / Crypto Volatility Indicator (REFERENCE)
Path: `TS/Indicator`. Read: `README.md` (RU), `docs/STATE.md`, `docs/HANDOFF.md`, `docs/AUDIT_2026-10-24.md`; spec in the Notion export `Адаптивный индикатор волатильности (возможные улучшения 2).md`.
- Does: micro/meso/macro vol analyzers (historical, rolling, Parkinson, Garman-Klass, GARCH(1,1), bursts, clustering, structural breaks, seasonality), regime detector (features, transition matrix, per-regime stats), KAMA family, hybrid LSTM/tree vol forecast, implied-vol/put-call/term-structure/basis from derivatives, REST (Flask+waitress), WS, Dash, alerts.
- Reusable: `engine/volatility/{micro,meso,macro}.py`, `engine/analysis/regime_detector.py`, `data/collectors/derivatives_data.py` (funding history, open interest, basis, term structure, options chain, parquet save/load) as the field list for the funding/OI recorder.
- Limits: 21.7k lines but 13 tests; 50-60 KB files with duplicated logic; synthetic generator explodes to 1e20 prices; live ccxt data never verified; TensorFlow import slow; ~20 undefined-name bugs only partly fixed; overlaps with the bot's own regime/vol signals; no liquidations feed.
- Port: lift formulas, not files. Estimators go to the L2/L5 feature library; the derivatives collector is a template for L2 OI/funding (add a liquidation stream).

### 3.8 DCA (SKIP)
`TS/DCA`: SPY/AGG/GLD monthly DCA vs "enhanced" DCA; stages 1-3 only (yfinance loader with TTL cache, indicators, `Portfolio` with reserves, `SignalGenerator`). Daily equity, no crypto, no engine; yfinance previously returned "No data". Nothing needed.

### 3.9 Crypto_Invest_backtester (SKIP)
`TS/Crypto_Invest_backtester/crypto_backtester.py` (one 38 KB file): zone accumulation + TP ladder on Binance daily. QA RED: ATH take-profit and post-TP4 stop use future data (2 P0), fills at level price on gaps, no fees, wrong "realized profit". Only the paginated klines loader is reusable and the platform has one.

### 3.10 Stock Prediction ML (REFERENCE)
`RS/Stock Prediction ML`: XGBoost/LightGBM/ensemble on SPY, 50+ features, Optuna (`src/trainer.py`), time-series split, causal backtester, Dash. After the audit removed leakage (global scaler, price-level features, +-2% target with no Up/Down classes) honest metrics are accuracy ~0.45 (3-class), AUC ~0.60. Value: the leakage checklist in `docs/HANDOFF.md` and `docs/AUDIT_2026-10-24.md` as AlphaLab regression tests. Code equities-only.

### 3.11 Quality Factor Portfolio (SKIP)
`RS/Quality Factor Portfolio`: Quality Score (profitability 35 / growth 15 / safety 40 / payout 10), quarterly backtest, Streamlit; needs company fundamentals. Folder contains ~35 stray pip `.whl` files. Simple backtest has same-quarter look-ahead.

### 3.12 Notebooks tree (`RS/Notebooks`)

| Folder | Content | Verdict |
|---|---|---|
| `crypto_flash_crash_analysis_full.ipynb` | 9 microstructure metrics for the 2025-10-10 crash: historical crash comparison, OI drop, CVD, market impact, spreads, roundtrip cost, volume across venues, cross-exchange prices, liquidation simulation (ccxt) | REFERENCE/PORT as venue-tiering study (L2, L4) |
| `Optimization/ML/` | `ml_pipeline_reference_v2.md` (38 KB: labels, bias checklist, purged+embargo CV, costs, MLOps), `basic_pipeline/*.py` helpers, notebooks 01-08 (GBC/LSTM/LGBM/XGB direction + full diagnostics), `labels_and_meta_models` 01-03; `validation_and_robustness`, `multi_asset_and_panel`, `production_mlops` are empty (`.gitkeep`) | REFERENCE (labelling, diagnostics); the empty folders are the AlphaLab gaps |
| `Optimization/Opti/` | 11 portfolio optimisation notebooks (Markowitz, Black-Litterman, Risk Parity, HRP, CVaR, Mean-CVaR, Robust, Max Diversification, Min/Inverse Correlation) + walk-forward comparison (504/63) | REFERENCE (allocation across strategies, later) |
| `MM models/` | NOT market making. MSFT "market models": forecasting zoo (ARIMA, Prophet, LSTM, GRU, RF, XGBoost x4, linear), HMM and MA regimes, Monte Carlo, RL, GNN. `VALIDATION_RULES.md` (chronological split, signal at t -> position t+1, 0.1% cost). `utils/signal_quality_metrics.py`, `utils/regime_detection_metrics.py` | REFERENCE: the 2 utils + rules only |
| `xg boost/`, `xg boost - копия/`, `ml/` | MSFT/Japan XGBoost experiments, many backups, fix scripts, DCA notebook | SKIP (duplicates, patches, broken archives) |
| `Новая папка/` | 5 Japan strategy notebooks: cross-sectional factors, JGB carry-and-roll, Nikkei TSMOM, cross-asset macro, options vol-carry (yfinance) | SKIP; TSMOM is a template for a directional plugin |
| `Новая папка (2)/lstm_msft.ipynb` | Keras-tuner LSTM direction on MSFT | SKIP |
| `Optimization/.venv*`, `kt_lstm_msft/`, `.cursor/` | environments and artifacts | SKIP (do not index) |

### 3.13 KnowledgeVault `projects/mfv-crypto-tail.md` (REFERENCE)
Condensed memory of 3.2 with transferable traps (pandas 3 CoW and pywt, numpy 2.4 `ptp`, `hash(str)` randomised per process, ffill look-ahead, purge formula, Windows sleep granularity, detached long runs). Seed for an AlphaLab "known traps" checklist. Fix the stale repo path when next edited.

## 4. Mapping to the five platform layers

| Layer | Take from | What |
|---|---|---|
| L1 Venues | Scalping (`symbols.py`, `rest_feed.py`), flash-crash notebook, GridBot `core/exchange.py` (ccxt wrapper, tick/precision handling) | Binance fapi endpoints and weights, 429 backoff, perpetual symbol filtering, venue comparison method. Nothing for DEX or prediction markets in these projects (S4 covers them). |
| L2 Data | Stat-arb `data_layer/` (gap detector, backfill, symbol mapper, `get_top_assets`), mfv `orderbook_ws.py` + `ccxt_loader.py`, Indicator `derivatives_data.py`, Scalping `oi_poller.py` | Recorder patterns, funding/OI/basis fields, liquidity-ranked coin catalog. No liquidation feed anywhere: new work. |
| L3 Strategy runtime | GridBot (grid), Stat-arb (pairs, Kalman, net edge, calculator), mfv RL env | Plugin candidates: grid, pairs. Funding/carry and cross-venue arb exist only as notes plus S4-A01 results. Directional/scalping: only the Nikkei TSMOM notebook and Scalping mover logic as a signal source. |
| L4 Manual terminal | Scalping UI behaviours (click to copy, double click to chart, sparklines, TTL rows), Stat-arb React components, flash-crash CVD and impact plots | UI ideas only. Nothing provides DOM ladder, footprint or clusters. |
| L5 Research lab | mfv (purged CV, block bootstrap, delta-CI, causality tests), Backtester (condition framework, binomial + bootstrap CI), Stat-arb (BH-FDR, EG, half-life), BacktestJP (hypothesis grid), Optimization/ML (labels, probability diagnostics), Stock ML + MM-models rules (leakage checklist), `signal_quality_metrics.py` | Pipeline: hypothesis -> backtest with honest costs -> validation (purged WF, bootstrap, FDR) -> report. Missing everywhere: deflated Sharpe, PBO/CPCV, White reality check. |

## 5. Recurring defects to design out (seen in 2+ projects)

1. Look-ahead via the forming bar or same-close fills: stat-arb R-01/R-09, Crypto_Invest ATH TP, Quality backtest, mfv on-chain ffill. Rule: signal at bar t fills at t+1 or later, completed bars only, causality perturbation test per feature.
2. Full-sample fallbacks (global scaler, full-sample hedge ratio, full-history ATH): Stock ML, stat-arb R-07, Crypto_Invest. Rule: nothing is fitted beyond the train window.
3. No multiple-testing correction on hypothesis grids: BacktestJP, Backtester conditions. Only mfv (delta-CI) and stat-arb (BH) do it. Rule: log every hypothesis tried and report adjusted q or deflated metrics.
4. Costs ignored or wrong: Crypto_Invest (none), GridBot paper (no queue/fees realism). Stat-arb net-edge is the good model; S4 proved fees dominate. Rule: cost model is a mandatory input.
5. Simulators that fill too easily (ticker-price fills, same-close fills). Rule: reuse the S4-H01 honest-paper profile.
6. Fixtures from the wrong source (mfv recorder wrote 0 rows with green unit tests). Rule: every recorder gets a live smoke check asserting rows > 0.
7. Zombie environments: broken `.venv` pointing to a missing Python 3.13 (GridBot, DCA, Backtester, Quality, Indicator); PyPI TLS interception; Cyrillic path breaks `uv`. Port into the Rust/Docker platform instead of reviving these.
8. Hygiene: GridBot plaintext credentials (rotate), `.venv`/`.idea` in Indicator git history (495 files), pip wheels in the Quality folder.

## 6. Suggested port order (smallest useful first)

1. L5: validation kit (purged WF, block bootstrap, delta-CI, BH-FDR, causality-test helper) as a Python package next to `research/common/mmdb.py`. Sources: mfv + stat-arb + Backtester stats. About 1-2 days.
2. L5: `Hypothesis` interface (trigger/success/horizon) with the three Backtester conditions re-expressed on recorder bars.
3. L3: grid plugin (Rust) from GridBot level math and re-grid triggers, run through A/B + honest paper.
4. L3: pairs plugin. Needs a 2-leg paper venue and funding accrual first; start with the daily screener (net-edge table) as an L2/L5 report, then the Kalman live monitor.
5. L2: mover scanner on the existing market-data bus (Scalping logic) + OI/funding poller using the Indicator field list; add a liquidation stream.
6. L4: stat-arb UI layouts (spread chart bands, ranked table) when the terminal needs them.

## 7. Caveats

- Nothing was executed; test counts and "works" statuses come from each project's STATE/HANDOFF/README, not re-verified.
- Indicator and GridBot sources were sampled by function lists, not read line by line. Stat-arb `backtester.py` (59 KB) and `screener.py` were read via `RULES.md` and `REVIEW.md`.
- Notebook outputs (metrics) were not inspected except through docs; flash-crash results were not read.
- `RS/Crypto Market Research/runs/robustness/seed42..44` exist but were not summarised.
