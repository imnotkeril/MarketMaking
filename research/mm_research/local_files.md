# Research track: the owner's local notes and specs

Scope: every text file in the 8 folders named in the task (md, html, docx; png only where the md beside it is empty). No web. Read-only: nothing in those folders was changed.
Date: 2026-11-28. Paths below are shortened. `QP/` = `E:\Main\Dev\MD FILES\MD For coding agent\01_quant_platform`, `07/` = `...\MD\07_quant-trading`, `Q6/` = `D:\User\Рабочий стол\Новая папка (6) — копия\Quant`.

## TL;DR
1. 43 files, 25 unique texts. The `Q6/` folder holds no unique file: all 8 files are byte-identical (MD5) copies of files in `QP/`, `AlphaLab/` or `ML/`.
2. None of the files has live results, trade logs or P&L from a real market-making run. They are specs, playbooks, generic code templates and saved social posts. They show methods; they show no edge.
3. The most useful things for the bot are methods: (a) the HFT backtester rules in AlphaLab §6.5 (latency, queue position, fill probability, cancel lag), which match open task S3-B02; (b) the Avellaneda-Stoikov formulas in `QP/strategies` §6, which match S3-T01; (c) the validation set (walk-forward, deflated Sharpe, block bootstrap, purged CV, parameter sensitivity, cost sweep), which matches S3-B04.
4. The original MM spec (`MM_BOT_SPEC (1).md`, v1.0, Python) differs from `MM_BOT_V2.md` (Rust) in stack, not in strategy. Both set an adverse-selection target of "< 10 % of gross spread capture". Today adverse selection is about 150 % of it (+2 bps edge at the fill, -3 bps at the 5 s markout).
5. Under the v1 spec's own rate-limit table (Kraken 60 orders/min), a 500 ms two-sided cancel/replace loop would use roughly 4x the Kraken budget. Check this before any live work.
6. The regime-filter playbook gives a usable rule. Judge a regime filter by P&L impact, not by how accurate it is. Scale exposure instead of switching it on and off. Use asymmetric hysteresis. Fit at most a 2-state HMM.
7. The validation code in `QP/backtesting` has real bugs. Shuffling returns cannot change Sharpe, so that permutation test is meaningless. The DSR formula is mis-scaled. Regime quantiles use the whole sample. Fix these before using the code (section 4.2).
8. The other projects (AlphaLab, FX factor platform, stock ML, Knife Catcher, Polymarket, options notes) are specs or ideas with no code results. AlphaLab is the only one designed to share our Rust core (`shared_core`, the recorded data, the backtest engine).
9. Several claims are marketing or unverifiable: the Polymarket "$200/day" and "insider detector" posts, the ORB and gold-breakout posts, "55 % accuracy = significant", and "Production-Ready" on a draft. The Polymarket calendar "theta" trade is mis-analysed: on nested "by date" markets it is a 5-cent bet that the event happens between March and June.
10. On the brief's 5 questions these files say almost nothing about viability, venues, fee tiers, MM programs or tooling (Hummingbot, hftbacktest). They are useful only for Q2 (A-S formulas, OFI/CVD) and Q4 (validation, strategy families).

## 1. Inventory

Usefulness means usefulness for the MM bot. "dup" = identical MD5 to the file named.

| File | What it is | Size | Duplicate of | Use |
|---|---|---|---|---|
| APPS/MM APP/MM_BOT_SPEC (1).md | spec v1.0, Python MM bot ETH/USDC | 44 KB | (predecessor of repo MM_BOT_V2.md) | high: original targets, rate limits, params |
| APPS/AlphaLab/ALPHALAB_SPEC.md | spec v1.0, Rust research platform, shared core with MM bot | 78 KB | - | high: HFT backtester §6.5, overfit rules §2.2, §15.2, refs §20 |
| APPS/AlphaLab/quant_pipeline.md | guide: equity stat-arb fund pipeline, 19 stages | 17 KB | = QP/research_pipeline/...stat_arb...md = Q6/quant_pipeline.md | med: alpha decay, TCM, attribution |
| QP/research_pipeline/quant_equity_stat_arb_production_pipeline.html | same content rendered as HTML | 36 KB | = Q6/quant_pipeline (1).html; text = quant_pipeline.md | (dup) |
| APPS/AlphaLab/ТЗ_DataLayer.md | spec: Python market-data layer Binance/Bybit/OKX | 18 KB | = QP/data_layer/market_data_layer_tz.md = Q6/ТЗ_DataLayer.md | med: funding/OI, backfill + gap fill |
| QP/data_layer/industrial_financial_data_sources_stack.md | article (AI research digest): data vendors | 40 KB | = Q6/Промышленный стэк...md | low |
| QP/data_layer/data_layer_full_documentation.md | guide + code: L1-L3.5 feeds, CVD, Deribit | 17 KB | - | low-med (we already have more) |
| QP/backtesting/backtester_engine_full_documentation.md | guide + code: vectorized + event-driven backtester | 20 KB | - | med (shows the touch = fill flaw) |
| QP/backtesting/strategy_validation_full_documentation.md | guide + code: permutation, DSR, WFA, sensitivity | 18 KB | - | high as a checklist, buggy code |
| QP/strategies/strategies_full_documentation.md | guide + code: 7 strategies incl. A-S MM, orderflow | 14 KB | - | high: A-S §6 |
| QP/portfolio_risk/risk_management_full_documentation.md | guide + code: sizing, stops, limits, stress | 14 KB | - | med |
| QP/portfolio_risk/regime_filter_playbook.md | playbook: regime score, hysteresis, validation | 13 KB | = Q6/regime_filter_playbook.md | high |
| QP/portfolio_risk/portfolio_management_playbook.md | playbook: vol target, DD ladder, Kelly, carry | 9 KB | = Q6/portfolio_playbook.md | med |
| QP/portfolio_risk/portfolio_optimization_methods_guide.md | guide: 10 portfolio optimizers + governance | 41 KB | = Q6/portfolio_optimization_guide (1).md | low (governance §"Мониторинг" med) |
| QP/research_pipeline/ml_pipeline_financial_timeseries.md | guide + code: ML for financial series v2 | 39 KB | = ML/ml_pipeline_reference_v2.md = Q6/ml_pipeline_reference_v2.md | med-high: purged CV, bootstrap, cost labels |
| QP/architecture/quant_portfolio_full_architecture.md | plan: portfolio repo of 7 strategies (for employers) | 6 KB | - | low |
| QP/infrastructure/configuration_and_infrastructure.md | config templates (yaml, pyproject) | 13 KB | - | low (A-S default params) |
| QP/visualization_reporting/visualization_and_reporting.md | plotting code + notebook template | 13 KB | - | low |
| APPS/FX Trading APP/FX_Quant_Platform_TZ.md | spec: FX factor research platform (carry/mom/value) | 39 KB | - | low (haircut Sharpe §5.3) |
| ETC/ML/TZ_Stock_ML.md | spec: XGBoost/LightGBM stock direction | 18 KB | - | low |
| ETC/Indicator/Описание стратегии Knife Catcher.docx | strategy description (Keltner mean reversion) | 19 KB | - | low |
| 07/A Trend-Following Strategy (18%...).md | article digest (QuantifiedStrategies on Zarattini-Antonacci) | 4 KB | - | low |
| 07/ATR becomes more powerful...md (+3 png) | social post: ATR filter, gold breakout stats | 1 KB | - | low |
| 07/Avellaneda–Stoikov sim UI (draft).md (+png, viewed) | one-line note + screenshot of a toy A-S simulator | 0.2 KB | - | low (idea for a sim page) |
| 07/Here is a profitable trading strategy...md | social post: opening-range breakout | 2 KB | - | low |
| 07/How to Harvest $200 day on Polymarket...md | social post: Polymarket calendar spread | 3 KB | - | low (flawed) |
| 07/Polymarket insider detector (draft).md (+png) | social post: wallet-timing detector | 1 KB | - | low (marketing) |
| 07/Lessons from the 50 Delta option.md | article (Moontower): delta vs probability | 11 KB | - | low-med (skew intuition) |
| 07/Straddles, Volatility, and Win Rates.md | article (Moontower): win rate vs expectancy | 9 KB | - | med (win rate is not edge) |

PNG files not viewed: the 3 ATR images and the Polymarket image, because their md files have text.

## 1b. MM_BOT_SPEC (1).md (v1.0) vs MM_BOT_V2.md (v2.0, built)

The v1 spec has the same pipeline as V2: 3 venue feeds -> signals (CumDelta, OFI, momentum, vol accel, large print) -> regime (GMM + rule fallback) -> quoting (base spread x regime mult, linear inventory skew, sizer, 500 ms) -> pre-trade risk -> router -> TimescaleDB/Redis -> read-only dashboard. Same business goals (§1.2 in both): position <= ±2 ETH, adverse selection < 10 % of gross spread capture, quote refresh p99 <= 500 ms, order p99 <= 50 ms.

What changed in V2: the stack moved from Python 3.12/asyncio/ccxt-pro/FastAPI/React-Vite to Rust/tokio/axum + Next.js; GMM moved to PyO3; V2 added the "shared core with AlphaLab" goal (V2 §1.3); the dashboard grew to 8 pages; and V2 added JWT + PIN controls (v1 says the dashboard is strictly read-only, SEC-17).

v1 items with concrete values (§8.1 config) that are worth comparing with today:
- `base_spread_bps: 17`, `quote_size_eth: 0.65`, `inventory_skew_max_bps: 25`. Our `config/config.yaml` has `base_spread_bps: "10"` and `max_skew_bps: "25"`, and the brief says quotes sit at the touch. v1 assumed a quoted spread wider than the touch. Nobody has ever tested on data whether 17 bps or touch quoting is better; that is S3-B04.
- Regime multipliers: trending spread x1.5, size x0.7; chaotic x1.2, size x0.5. These are untested guesses.
- `daily_loss_limit_pct: 12`, `max_drawdown_pct: 18`. These are very loose for a market maker. For comparison, `QP/portfolio_management_playbook` §1.2 starts cutting risk at a 10 % drawdown.
- Rate limits (§7.3): Binance 10 orders/s, Coinbase 30 req/s, Kraken 60 orders/min. A 500 ms cancel+replace of bid and ask is about 4 actions/s per venue = 240/min. That is 4x the Kraken figure and 40 % of the Binance figure. These numbers are the owner's assumptions; check each venue's current docs before live work.
- §4.5: the VPS is planned "close to exchange co-lo (AWS Tokyo / Equinix TY2)". Today the bot runs on home internet.

Spec items not built, or built only partly (from `docs/SPEC.md` §1 and `docs/BOT_SUMMARY.md`):
- Live venue clients, post-only orders and maker rebates (FR-OR-01). Paper only, by design.
- GMM regime classifier (FR-R / §5.3): compiled behind the `ml` feature, off by default, no trained model. The rule-based fallback is what runs.
- Hedge ratio "computed from net delta; logged every cycle" (v1 FR-RM-05): no hedge leg exists, and no perp hedge is in either spec (v1 §1.4 puts derivatives hedging out of scope).
- Alerting via Alertmanager to Telegram/PagerDuty (v1 §12.6): log-only for now; the Telegram token is pending from the owner (F-01).
- Grafana dashboards are empty. Vault is not used (`.env` only).
- Co-located VPS: not done.
- The adverse-selection business goal (< 10 % of gross spread capture) is far from met: about 150 %.
- Backtesting was "out of scope (separate project)" in v1 §1.4. The repo now has a replay backtest, which goes further than the spec.

## 2. What is directly useful for the MM bot

### 2.1 Fill realism (S3-B02, queue-aware paper fills)
- ALPHALAB_SPEC §6.5 "HFT Backtester": model latency (example 5 ms round trip), FIFO queue position ("you're not first in queue"), fill probability at the touch, and cancel lag. The config sketch is `latency_ms`, `queue_position_pct` (0 = front, 1 = back), `fill_probability` ("at touch: 0.3-0.7 realistic", no source given), `cancel_latency_ms`. This is the exact gap the brief names: paper fills assume we are first in the queue.
- `QP/backtesting/backtester_engine` "Event-Driven Backtester" `simulate_fill`: a limit order fills whenever the bar's low or high touches the price. Treat this as the anti-pattern. It is the same optimistic assumption our paper venue makes.
- ALPHALAB §15.2 BT-01..08: no look-ahead; apply costs before P&L; out-of-sample (OOS) must be strictly later in time; at least 200 OOS trades; always show the IS/OOS Sharpe ratio; report a p-value against a permutation baseline.

### 2.2 Quoting model (S3-T01, Avellaneda-Stoikov)
- `QP/strategies` §6 "Market Making": reservation price `r = mid - q*gamma*sigma^2*(T-t)`, total spread `gamma*sigma^2*(T-t) + (2/gamma)*ln(1 + gamma/kappa)`, quotes `r ± spread/2`. The metrics listed there are fill ratio, adverse selection (% of fills before a large move), max inventory and P&L per fill.
- Default parameters in `QP/infrastructure` `config/strategies.yaml`: `gamma 0.1, kappa 1.5, sigma 0.02, max_inventory 10, spread_min_bps 5`. The A-S sim screenshot (07/) uses gamma 0.5, kappa 1.5, sigma 2.0, tick 0.1 on a synthetic book. These are placeholders, not calibrated values. sigma and kappa must be fitted in our units (price per second; arrival intensity against distance from mid).
- Gap the files do not cover: crypto trades 24/7, so the `(T - t)` session-end term needs either a rolling horizon or the infinite-horizon / Gueant-Lehalle-Fernandez-Tapia form. The files also have no method for estimating kappa from fills. The web tracks must fill both gaps.
- Note for the bot: A-S controls inventory risk, not adverse selection. Our loss is adverse selection (5 s markout -3 bps), so A-S alone is not expected to fix it. This is my inference; the files do not say it.

### 2.3 Signals and how to test them
- `quant_pipeline.md` §06: measure a signal by its information coefficient. `IC = corr(signal_t, ret_{t+1})`, `ICIR = mean/std` with a 0.5 target, t-stat > 2, and an IC decay curve over horizons. This can be applied directly to OFI, microprice, CumDelta and lead-venue moves against forward mid returns at 0.5/1/5/30 s. It would say whether a signal has any predictive power before an A/B costs 6 h. S2-T03 already showed a sign flip between symbols.
- `quant_pipeline.md` §08 (decay detection: rolling IC, CUSUM, Bayesian changepoint) and §19 (auto-disable at IC t-stat < 1.5, shadow A/B before production, paper before production). Our A/B stand already does the shadow part.
- `ml_pipeline` §1: build labels net of costs ("only moves larger than 2-3 spreads"). Meta-labeling: a primary rule says quote or not, and a secondary model predicts whether the resulting fill will be profitable. This maps onto a "quote or pull" toxicity model trained on recorded markouts.
- `QP/data_layer` L3.5 and `QP/strategies` §7: CVD z-score, tape speed and OI change as confirmation. We already compute CumDelta and momentum; tape speed and OI are not in the bot.
- `regime_filter_playbook` §2.2 and §2.3: funding rate and OI are the "leading" crypto signals (overheated if funding > 0.01 %/8 h); ETF flows and stablecoin supply lag. This needs a perp data feed we do not have; ТЗ_DataLayer §3.5 specifies how to collect it (REST every 5 min).

### 2.4 Validation (S3-B04 tuning; all future A/Bs)
- `QP/backtesting/strategy_validation`: walk-forward §3, deflated Sharpe §2, parameter sensitivity §6, and a final checklist (IS/OOS ratio < 2, DSR > 0.95, wide plateau in parameters, regime analysis). Use it as a checklist; the code has bugs (4.2).
- `ml_pipeline` §10: purged + embargoed CV (needed because 5 s markout labels overlap in time); stationary block bootstrap for a Sharpe CI (`block_size=20`); a cost-sensitivity sweep (0/2/5/10/20 bps); stability of feature importance across folds; and a label-permutation leakage test.
- ALPHALAB §2.2: IS/OOS Sharpe ratio > 0.9 excellent, 0.7-0.9 acceptable, < 0.5 overfit. §20.2 references: PBO (Bailey et al. 2014), Deflated Sharpe (Bailey & López de Prado 2014), a 2024 paper reporting that CPCV beats walk-forward, and arXiv 2512.12924 (walk-forward over 34 OOS periods for microstructure signals).
- FX TZ §5.3: Harvey-Liu haircut Sharpe with a BHY/Bonferroni multiple-testing correction.
- How this fits our numbers. Ten experiments so far, each judged against a 0.3 bps A/A bar. DSR thinking says the bar should rise with the number of variants tried. A grid search in S3-B04 needs a hold-out day and a trial count. A block bootstrap of per-fill net markouts would replace the single A/A noise number with a confidence interval.

### 2.5 Regime handling
- `regime_filter_playbook` §I and §IV: map a regime score to an exposure scalar (100/70/40 %) rather than on/off; enter risk-off fast (1-2 periods) and return slowly (5-10); add hysteresis; count transition cost explicitly ("+0.3 Sharpe before costs can be +0.1 after"). §V: 2-state HMM only; 3+ states are "almost always overfitted"; watch for label switching. §5.2: a simple threshold vol regime (`rv > mean + 1.5 std`). §VI: validate by walk-forward P&L with and without the filter, and by sensitivity to the lookback window.
- How this fits the bot: our rule regime (vol > 80 % → CHAOTIC, |momentum| > 0.7 → TRENDING) has never been evaluated by markout with and without it. The playbook's method gives a direct test. The toxicity-adaptive spread result (S2-T02: widening leaves the touch and fills stop) is the on/off failure the playbook warns about.

### 2.6 Risk and sizing
- `portfolio_management_playbook` §1.2: drawdown ladder (cut risk 25 % at -10 %, 50 % at -15 %, no new positions at -20 %, full risk-off at -25 %; restore gradually). §3.2: quarter-Kelly. §1.1: vol targeting (crypto 15-25 %). §5.1: carry layer = funding arbitrage / spot-perp basis.
- `risk_management` doc: Monte-Carlo bootstrap of drawdown and VaR/CVaR. Our bot has binary limits (daily loss, drawdown kill); a graded ladder is an option.
- `portfolio_optimization_methods_guide` "Мониторинг": "never change the model during a drawdown"; run a new version on paper in parallel for 3-6 months; realized/forecast vol > 1.3 means risk is underestimated.

### 2.7 Data layer
- ТЗ_DataLayer: adds Bybit and OKX, funding and OI history (hypertables given), backfill with gap detector and a WS buffer at the backfill→live seam, daily Parquet export for the backtester and ML. Our recorder (books and trades since 2026-11-23) covers spot only and has no funding or OI.
- ALPHALAB §5.2: volume, dollar and tick bars; §5.5: data quality checks before any backtest (gaps, 5-sigma spikes).
- ALPHALAB Appendix: a `shared_core` crate shared by the MM bot and AlphaLab (types, venue clients, rolling stats, order book). Our workspace already has `shared_core`, so the plan is partly in place.

## 3. Other projects and strategies the owner has sketched

**AlphaLab** (ALPHALAB_SPEC, plus quant_pipeline and ТЗ_DataLayer in the same folder). A research-only platform (no execution) for crypto, equities, futures, options and FX, on Rust + PyO3 + Next.js. Parts: data layer (Parquet + LRU), a unified vectorized and tick backtester (Rayon, 1000 backtests in < 5 min), a strategy template library (~35 templates incl. FundingRateArb, OFI alpha, CumDeltaReversal), alpha discovery (Bayesian optimization, GA, WorldQuant-style genetic programming with filters IS Sharpe > 0.5 → OOS > 0.8 → correlation < 0.3 → permutation p < 0.05), factor lab (IC, decay, quintiles, HMM) and portfolio construction (MV, risk parity, Kelly). Maturity: a detailed spec with 9 dashboard pages and a reading list; no code is referenced. Relation to us: it is designed as the MM bot's sibling on the same Rust workspace. Our tick replay backtest, the TimescaleDB recordings and the Next.js terminal are its natural seed. The HFT backtester in §6.5 is what our backtest needs next. Risk: the scope is very large; the "1000 strategies" discovery loop is a multiple-testing machine unless DSR/PBO is built in from day one, which §8.1 partly does.

**FX Quant Platform** (FX_Quant_Platform_TZ). An academic-style G10 + EM FX factor platform: carry, momentum, PPP value and volatility factors; IC-weighted composite; Ledoit-Wolf and DCC-GARCH covariance; 3-state HMM; ERC risk budgeting; walk-forward (3 y train, quarterly step); haircut Sharpe; Fama-MacBeth attribution; OANDA paper trading; Streamlit dashboard. Explicitly no crypto and no HFT. Positioned as a portfolio piece for a junior quant FX role. Maturity: staged spec (6 stages of about 1-2 weeks each), dated June 2026; no results. Relation: shares methods (walk-forward, haircut Sharpe, regime HMM), not infrastructure. It is daily Python on FRED/BIS data, so our Rust tick stack does not help it.

**Stock ML** (TZ_Stock_ML, plus the ml_pipeline reference). XGBoost/LightGBM direction prediction for 20-50 US stocks, 1-20 day horizon, 50+ technical features, Optuna, SHAP, Dash. Success = OOS direction accuracy > 55 %, Sharpe > 1. Maturity: spec labelled "Production-Ready" v1.0 with a code skeleton only. Relation: none to MM infrastructure. The companion ml_pipeline guide is the more valuable document: its CV and leakage rules apply to any model we might train on order-flow features.

**Knife Catcher** (docx). A long-only mean-reversion indicator strategy: 20-period EMA/SMA centre line, Keltner bands at 3/4/5 ATR as three scaled entries (up to 2 adds), exits in four 25 % steps (centre line, then upper bands 3/4/5 ATR), break-even stop after TP1, pause after two consecutive losses, 5 % of capital per entry. Maturity: description of a charting-platform strategy (looks like TradingView); no market, timeframe, code or backtest. Relation: none to MM. As a mean-reversion bet it is the opposite exposure of our market maker (it buys the falling knife that picks our bids off). Its "wait for 3-5 ATR dislocation" idea could become a regime input ("do not quote the bid when price is more than 3 ATR below EMA"), but that is untested speculation.

**Polymarket** (two 07/ notes). (a) A "calendar spread": buy the June YES and sell the March YES of the same event to "harvest theta". (b) An "insider detector" that scores wallets by win rate and entry timing before resolution, with a plan to copy their trades. Maturity: saved social posts; no code of the owner's. Relation: prediction-market market making is one of the brief's venues, and the bot's quoting engine could quote binary books in principle. These notes do not address market making there. (a) is mis-analysed (section 4). (b) is a copy-trading idea and raises an ethics and legality question (trading on others' likely inside information).

**Options notes** (two Moontower articles). (1) Delta is a hedge ratio, not a probability: N(d1) vs N(d2), skew moves the 50-delta strike. (2) A fairly priced straddle costs about 0.8·σ·√T, wins only ~42 % of the time at zero expectancy, and win rate is not expectancy under skew. Maturity: educational articles, sound as far as I can check. Relation: there is no options infrastructure. The useful lesson for us: judge the bot by expectancy (net bps per fill, markouts), not hit rate. A market maker resembles a short-option book against informed flow: it wins small often and loses big occasionally. That analogy is my inference, not stated in the files.

**Quant portfolio repo** (`QP/architecture` and siblings). A Python "quant-strategies" repo with 7 strategies (pairs, factor L/S, trend, macro liquidity, vol carry, market making, orderflow), a shared backtester and notebooks, explicitly to "impress employers". It rates market making 3/5 priority, with high data and logic complexity, and recommends starting with trend. Maturity: documentation plus code templates, no results. Relation: it duplicates in Python what our Rust stack already does better for MM. Its A-S and orderflow modules are the only MM content.

**Trend and breakout posts** (07/). Industry trend following (Zarattini & Antonacci via QuantifiedStrategies); an ATR fast/slow expansion filter with a gold (GC) swing-breakout result; an opening-range breakout on US index futures. Maturity: saved posts. Relation: none to MM. They are candidate "beyond MM" families for Q4.

## 4. Claims to flag

### 4.1 Marketing or unverifiable
- "How to Harvest $200/day on Polymarket": the title figure appears nowhere in the body; the author says "am still learning". **[marketing]** Worse, the worked example is wrong for nested "by date" markets ("BTC above $100k by March / by June"). March YES implies June YES, so the June price is always ≥ the March price. Buy June at 0.65 and sell March at 0.60. Hit before March: +0.35 - 0.40 = -0.05. Never hit: -0.65 + 0.60 = -0.05. Hit between March and June: +0.95. It is a 5-cent bet on the event landing in that window, not theta harvesting. If the markets are instead "price above X on date" (not nested), the hedge logic in case 2 does not hold either.
- "Polymarket insider detector": "sees the future", "make you a millionaire", 847,000 wallets, 97.3 % win rate, p = 2.4e-14, $4.7 M. No method or data is shown. A screen over 847k wallets guarantees some extreme p-values (multiple testing). **[marketing]**
- "Here is a profitable trading strategy that works" (ORB): claims a 15-year backtest but shows none (the image was not saved). **[marketing]**
- ATR/gold post: "21.7 y, 1,454 trades, 54.6 % win, PF 1.48, Sharpe 1.04, MaxDD 11.4 %": single author, unaudited, and parameters such as "exit on the 5th 60-min bar (3rd/4th similar)" were chosen with hindsight. **[weak]**
- Trend-following "18 % annual since 1926, Sharpe 1.39": a digest of a real paper. The same digest reports that the investable ETF version since 2005 had a Sharpe of 0.61 against SPY's 0.59. The headline number is not what an implementer gets. **[weak]**
- A-S sim note: "one-shots an A-S sim with beautiful UI in 2 minutes": it says the UI was easy to make, not that the strategy works. The screenshot is a synthetic book (realized P&L 550, latency 0.7 ms). **[marketing]**
- TZ_Stock_ML: status "Production-Ready" on a skeleton. "55 % directional accuracy means statistically significant": that depends on sample size and is not significant if accuracy is mostly on small moves. Sharpe > 1 success criterion has no cost model. Tickers (NVDA, TSLA) are picked with hindsight. **[weak]**
- ALPHALAB §2.1: "100 strategies, Sharpe 0.8, corr 0.1 → portfolio Sharpe ≈ 2.5". The formula is correct only if all the strategies are real (not overfit) and the correlations hold in stress. §8.1 pass rates ("10-20 %", "5-10 %") have no source. §6.5 "fill probability at touch 0.3-0.7 realistic" has no source. **[weak]**
- quant_pipeline §18: "internal netting cuts market impact by 20-40 %"; "large funds hold 5,000-50,000 alphas". No source. **[weak]**
- regime_filter_playbook §VIII: "Sharpe +0.2-0.5, MaxDD -20-40 %, false signals 20-40 %". No source. **[weak]**
- `industrial_financial_data_sources_stack`: an AI-assembled digest citing vendor and LinkedIn pages; prices are "according to articles". Verify before buying anything.

### 4.2 Technical errors in the owner's reference code (fix before reuse)
- `strategy_validation` §1 `permutation_test`: shuffling a return series leaves its mean and std unchanged, so the permuted Sharpe always equals the real one and p ≈ 1. A valid test permutes signals against returns, or flips signs, or block-bootstraps.
- `strategy_validation` §2 DSR: SR* omits the sqrt of the variance of trial Sharpes and mixes annual and per-period units; `kurtosis()` from pandas is excess kurtosis but the formula needs raw kurtosis ((k - 1)/4 must become (excess + 2)/4). The text "100 combos → expected best random Sharpe ~2.5" holds only for a specific sample length.
- `strategy_validation` §3: `is_oos_ratio` divides a mean return by a mean Sharpe. That mixes units.
- `risk_management` §5 `volatility_regime`: thresholds come from full-sample quantiles. That is look-ahead.
- FX TZ §5.3 haircut Sharpe: returns the critical threshold Sharpe rather than the Harvey-Liu haircut; the BHY step-up is replaced by a single c(M)-scaled Bonferroni cut.
- `QP/data_layer` L3 `OrderBookFeed`: treats Binance `depth20@100ms` partial-book snapshots as deltas, so stale levels never leave the book.
- `QP/backtesting` event-driven engine: limit orders fill on bar touch (see 2.1). `Position.update` mis-handles flips through zero (sells from a short book a P&L).

## 5. The brief's 5 questions, as far as these files go

**Q1 Viability for a small operator.** Mostly silent. Only indirect points:
- The v1 spec planned a Tokyo co-located VPS (§4.5) and maker rebates via post-only orders (FR-OR-01). The owner assumed both from the start; neither exists now.
- `QP/data_layer/industrial...` §4.5 says professional options feeds are "needed if you build HFT / market making; not suitable for ordinary SaaS". That is an equities/options remark.
- `QP/strategies` rates market making 3/5 with high data and logic complexity, behind trend, pairs and factor.

No file covers fee tiers, VIP or MM programs, DEX/AMM LP, Hyperliquid or perps market making. The two Polymarket notes are directional or relative-value, not market making.

**Q2 How pros do it.** Partial.
- A-S formulas and parameters (`QP/strategies` §6; config defaults).
- Microstructure signals: OFI, CVD, tape speed, OI (`QP/data_layer` L3.5; AlphaLab §7.1 HFT family; quant_pipeline §05).
- Queue, latency and fill-probability modelling as a principle (AlphaLab §6.5).
- Square-root impact and Almgren-Chriss for execution (quant_pipeline §15 and §17).
- Funding and OI as leading crypto signals (regime playbook §2.2 and §2.3).

Silent on Gueant-Lehalle-Fernandez-Tapia, Cartea-Jaimungal, microprice theory, lead-lag, perp hedging of spot inventory, how kappa is fitted and online adaptation.

**Q3 Tooling.** Nearly silent. Named only: Jesse (zero look-ahead backtester) and Freqtrade/FreqAI/Hyperopt (ALPHALAB §20.3), WorldQuant BRAIN, mlfinlab (purged CV), Riskfolio-Lib and PyPortfolioOpt, ccxt-pro (v1 spec), backtrader and Zipline. No Hummingbot, no hftbacktest, no report of their results.

**Q4 Quant beyond MM.** This is where the files have the most:
- Strategy families with reference code: pairs/cointegration with half-life 5-60 days, factor L/S, trend (MA cross, Donchian/Keltner breakout, ATR sizing), macro liquidity, vol carry, CVD orderflow (`QP/strategies`).
- Crypto-specific families: FundingRateArb, CryptoMomentum, funding mean reversion as a worked hypothesis (ALPHALAB §7.1 and §8.4); carry layer = funding / basis (portfolio playbook §5.1).
- Validation: walk-forward, DSR, PBO, CPCV, haircut Sharpe, block bootstrap, permutation, parameter plateaus, cost sweeps, IS/OOS ratio thresholds, minimum 200 OOS trades (sections 2.4 and 4.2 above).
- Realistic expectations: Sharpe 1.0 normal, 1.5 good, 2.0+ institutional; "Sharpe 3+ sustained is extremely rare" (portfolio playbook §VI). IC > 0.02 counts as useful (ALPHALAB §9.2).

Silent on edge and capacity numbers specific to crypto (no funding-carry yields, no cross-exchange arb spreads).

**Q5 Recommendation for our bot.** The files do not make one. Read together, they point to these steps, in this order. This is my synthesis, not a statement in the files.
1. Make the simulator honest before tuning anything: queue position, latency, cancel lag and fill probability (AlphaLab §6.5). This is S3-B02.
2. Test each signal by IC and IC decay at 0.5-30 s horizons on the recorded data before any live A/B (quant_pipeline §06). Drop signals with no out-of-sample IC.
3. Tune spread, size, skew and quote life on the fixed backtest using walk-forward with a hold-out day. Use a block-bootstrap CI and a trial-count-aware bar such as DSR or haircut Sharpe (`ml_pipeline` §10, strategy_validation, FX §5.3). This is S3-B04.
4. Only then try A-S. Calibrate sigma and kappa from our own fills; treat the doc defaults as placeholders. This is S3-T01.
5. Treat regime handling as an exposure scalar with hysteresis, judged by markout P&L (regime playbook).
6. As a side branch, start collecting funding and OI (ТЗ_DataLayer §3.5) so that the carry/basis family the playbooks list can be tested later.

Read: E:\Main\Dev\Rust\MarketMaking\research\mm_research\BRIEF.md, E:\Main\Dev\Rust\MarketMaking\docs\BOT_SUMMARY.md, E:\Main\Dev\Rust\MarketMaking\MM_BOT_V2.md, E:\Main\Dev\Rust\MarketMaking\docs\SPEC.md, E:\Main\Dev\Rust\MarketMaking\config\config.yaml, and all files listed in section 1.
