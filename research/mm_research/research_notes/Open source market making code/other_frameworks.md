# Other open-source crypto trading frameworks and data tooling (relevance to a small Rust MM bot and small-operator quant)

Scope: Barter-rs, freqtrade, Passivbot, OctoBot, Jesse, Tardis, Crypto Lake, Cryptofeed, CCXT, funding-rate arbitrage repos. Snapshot taken 2026-11-28 via `gh api` (read-only) and docs scrapes. Tags: [strong] = primary source (code/docs) read directly; [weak] = secondary, partial, or interpretation of a snippet; [marketing] = vendor/self-promotional claim not independently verified.

Maturity snapshot (gh api, 2026-11-28) [strong]:

| Repo | Stars | Last push | Latest release | License |
|---|---|---|---|---|
| barter-rs/barter-rs | 2,379 | 2026-08-24 | barter-macro-v0.2.1 (2026-08-20) | MIT |
| freqtrade/freqtrade | 57,332 | 2026-11-27 | 2026.10 (2026-10-30) | GPL-3.0 |
| Drakkar-Software/OctoBot | 6,992 | 2026-11-27 | 3.0.0-beta3 (2026-10-08) | GPL-3.0 |
| jesse-ai/jesse | 8,841 | 2026-11-23 | no GitHub releases | MIT |
| enarjord/passivbot | 2,194 | 2026-11-27 | v8.1.0 (2026-08-10) | Unlicense |
| tardis-dev/tardis-machine | 313 | 2026-11-27 | 18.10.0 (2026-11-27) | MPL-2.0 |
| tardis-dev/tardis-node | 368 | 2026-11-27 | 18.12.0 | MPL-2.0 |
| tardis-dev/tardis-python | 151 | 2026-11-25 | 5.1.3 | MPL-2.0 |
| bmoscon/cryptofeed | 3,047 | 2026-11-27 | v3.0.5 (2026-11-18) | custom (NOASSERTION) |
| ccxt/ccxt | 45,007 | 2026-11-27 | v4.5.94 (2026-11-23) | MIT |
| nkaz001/hftbacktest | 5,147 | 2025-12-23 | rust-v0.9.4 (2025-12-10) | MIT |
| crypto-lake/lake-api | 75 | 2025-11-02 | none | Apache-2.0 |
| hummingbot/hummingbot | 21,417 | 2026-11-27 | v2.18.0 (2026-11-18) | Apache-2.0 |
| nautechsystems/nautilus_trader | 31,869 | 2026-11-27 | v1.231.0 (2026-08-02) | LGPL-3.0 |

Sources: `gh api repos/<owner>/<repo>` and `/releases/latest`, e.g. https://github.com/barter-rs/barter-rs, https://github.com/freqtrade/freqtrade, https://github.com/enarjord/passivbot, https://github.com/nkaz001/hftbacktest

Note: hftbacktest (the main open-source queue-aware MM backtester) has had no push since 2025-12-23, i.e. ~11 months quiet as of this snapshot [strong] — https://github.com/nkaz001/hftbacktest

---

## Q1. Barter-rs: Rust engine design, MM support, backtest fidelity, maturity, portable patterns

### Takeaway
Barter-rs is a clean, well-factored Rust trading *engine* (engine / instrument / data / execution / integration crates) with good architectural ideas (indexed O(1) state, audit stream to a replica state for UIs, external command channel, same system for live/paper/backtest), but its mock exchange only supports **market orders filled at the requested price with a flat fee and fixed latency** — no limit orders, no book matching, no queue. It cannot backtest a touch-quoting MM strategy; port its patterns, not its simulator.

### Cited Findings
- Workspace = 5 crates: `barter` (engine + state management), `barter-instrument` (exchange/instrument/asset types), `barter-data` (public market-data streams via a `MarketStream` interface), `barter-execution` (private account streams + order execution via an `ExecutionClient` interface, live or mock), `barter-integration` (low-level REST/WS framework), plus `barter-macro` [strong] — https://github.com/barter-rs/barter-rs (README)
- README claims Strategy and RiskManager are "plug and play" and facilitate "MarketMaking, StatArb, HFT, etc." [marketing] — https://github.com/barter-rs/barter-rs
- Notable design features listed in README [strong as design intent]: centralised cache-friendly state with O(1) lookups via indexed data structures (`IndexedInstruments`); Engine "AuditStream" consumed by an "EngineState replica manager" so non-hot-path components (UI, Telegram) read a replica rather than the hot engine; external Engine Commands (CloseAllPositions, OpenOrders, CancelOrders) and on/off `TradingState` toggled from another process while data still flows; mock MarketStream / Execution components so "back-testing on a near-identical trading system as live-trading"; utilities for "thousands of concurrent backtests" — https://github.com/barter-rs/barter-rs
- Example system wiring: `SystemBuilder` with `EngineFeedMode::Iterator` (sync) vs async, `AuditMode::Enabled`, start with `TradingState::Disabled`, subscriptions `SubKind::PublicTrades` and `SubKind::OrderBooksL1`, `LiveClock` vs historic clock [strong] — https://github.com/barter-rs/barter-rs (README example)
- Strategy is decomposed into separate traits/modules: `strategy/algo.rs` (generate algo orders), `close_positions.rs`, `on_disconnect.rs`, `on_trading_disabled.rs` [strong] — https://github.com/barter-rs/barter-rs/tree/develop/barter/src/strategy
- Mock exchange fill model (`barter-execution/src/exchange/mock/mod.rs`): config has only `latency_ms` and `fees_percent`; responses are delayed by `latency_ms` (client-to-exchange time offset `latency_ms/2`); `open_order` comments "Currently we only supported MarketKind orders"; `validate_order_kind_supported` accepts only `OrderKind::Market`; fill is at `request.state.price` for full `quantity`; fees = notional * `fees_percent`; cancel requests log "MockExchange received cancel request but only Market orders are supported" [strong] — https://github.com/barter-rs/barter-rs/blob/develop/barter-execution/src/exchange/mock/mod.rs
- Release cadence: latest tagged crate release 2026-08-20, last push 2026-08-24; ~2.4k stars [strong] — https://github.com/barter-rs/barter-rs
- A gh issue search for "limit order backtest" in barter-rs returned no results [strong, absence-of-evidence only] — https://github.com/barter-rs/barter-rs/issues

### Inferences
- For our bot, Barter's simulator is strictly weaker than what we already need (we quote passive limit orders at the touch; our loss is adverse selection on passive fills). A market-only, fill-at-requested-price mock would show zero adverse selection and zero queue risk — exactly the wrong answer for us.
- Patterns worth porting into our Rust bot: (1) indexed instrument/asset/exchange keys (`usize` indexes into Vecs) instead of string/hashmap lookups on the hot path; (2) audit stream -> replica `EngineState` for the dashboard_api so the UI never touches the hot engine (we already push msgpack WS; the replica pattern formalises it); (3) explicit `TradingState` + command channel (cancel-all / flatten / disable) decoupled from data processing; (4) strategy hooks split by lifecycle event (`on_disconnect`, `on_trading_disabled`) — maps directly onto our kill-switch and venue-disconnect handling; (5) a `Clock` abstraction (Live vs Historical) so the same engine runs on replay — useful for our backtest-clock work.
- Barter would not save us effort as a dependency: we would still have to write a queue-aware limit-order matcher (hftbacktest-style) ourselves.

### Gaps
- Did not read Barter's `backtest/market_data.rs` or `statistic` modules in detail; did not check whether a newer branch adds limit-order mocking. Discord discussions not accessible.
- No public evidence found of anyone running Barter for live MM with reported results.

---

## Q2. freqtrade: what its backtester cannot model, anti-overfitting tools, realistic returns

### Takeaway
freqtrade is a candle-based directional-strategy bot. Its backtester fills every order at the requested price with no slippage whenever the price is inside the candle's high/low, has no order book or queue model, and the docs themselves say backtesting "will never replace" dry-run. It has genuinely useful bias detectors (`lookahead-analysis`, `recursive-analysis`) but its hyperopt docs do not describe walk-forward or out-of-sample validation. Irrelevant for MM; somewhat useful as a reference for trend/candle strategies and for its bias-check methodology.

### Cited Findings
- Backtest assumptions (docs): entries at candle open unless custom price; "All orders are filled at the requested price (no slippage) as long as the price is within the candle's high/low range"; exit-signal exits at next candle open; stoploss exits "exactly at stoploss price, even if low was lower" (loss = 2*fees higher); "Low happens before high for stoploss"; fixed intra-candle evaluation order exit-signal > stoploss > ROI > trailing stop [strong] — https://www.freqtrade.io/en/stable/backtesting/
- `--timeframe-detail <tf>` loads a finer timeframe to simulate intra-candle movement [strong] — https://www.freqtrade.io/en/stable/backtesting/
- Docs warning: backtesting "will **never** replace running a strategy in dry-run mode" [strong] — https://www.freqtrade.io/en/stable/backtesting/
- No order-book depth, queue position or partial-fill-by-liquidity modelling is described anywhere in the backtest assumptions [strong, by absence in the assumptions list] — https://www.freqtrade.io/en/stable/backtesting/
- `lookahead-analysis`: runs a baseline full backtest, then re-runs separate backtests per entry/exit with a 1-pair pairlist on sliced data, and compares indicator columns and entry/exit timing; flags changed indicators as biased. Caveats: only verifies signals that actually triggered (false negatives possible); pairlist-dependent strategies flagged as false positives; forces market orders unless `--lookahead-allow-limit-orders`; FreqAI targets falsely flagged [strong] — https://www.freqtrade.io/en/stable/lookahead-analysis/
- `recursive-analysis`: recomputes indicators with varying `startup_candle_count` and reports % difference on the last row, to size warm-up for recursive indicators (EMA etc.); only covers `populate_indicators`/`@informative`, not entry/exit logic [strong] — https://www.freqtrade.io/en/stable/recursive-analysis/
- Hyperopt uses optuna (sampler: NSGAIIISampler per docs); built-in losses include Sharpe/Sortino (daily variants), MaxDrawDown (several), Calmar, ProfitDrawDown, MultiMetric, OnlyProfit, ShortTradeDur [strong] — https://www.freqtrade.io/en/stable/hyperopt/
- Hyperopt overfitting guidance is thin: decimals limited to 3 places because finer precision "will usually result in overfitted results"; "best results are usually not improving much after 500-1000 epochs". The page does not mention walk-forward or out-of-sample validation [strong] — https://www.freqtrade.io/en/stable/hyperopt/
- FAQ on returns: "it will _always_ be a gamble, which should leave you with modest wins on monthly basis but you can't say much from few trades" [strong] — https://www.freqtrade.io/en/stable/faq/
- Community reality checks (Reddit, self-reported, unaudited): a post claiming 33 of 42 public freqtrade strategies lost money over 8 years of BTC data [weak] — https://www.reddit.com/r/SideProject/comments/1vuw9vg/i_backtested_42_public_freqtrade_strategies_on_8/ ; a post where "best" parameters "collapsed out-of-sample" and the headline result was "near the extreme tail" of a parameter sweep [weak] — https://www.reddit.com/r/algotradingcrypto/comments/1uw38by/redditors_called_out_my_overfit_backtest_i_ran/ ; a "+281%" freqtrade claim whose replies question slippage/fees/live duration [weak; claim itself treat as marketing] — https://www.reddit.com/r/CryptoTradingBot/comments/1syl4mp/my_freqtrade_bot_turned_1k_into_38k_usdt_281_on/

### Inferences
- freqtrade's lookahead method (re-run on truncated data, diff the features/signals) is directly portable to our research: for any feature used by quoting/skew (e.g. lead-venue fair value, OFI), recompute it on data truncated at t and assert equality with the full-pass value at t. Cheap and catches leakage in Polars/pandas pipelines.
- Its hyperopt-with-no-walk-forward workflow is a known overfitting trap; for our parameter sweeps (e.g. S3-E02/E03), use walk-forward or at least train/holdout by date and report the distribution across the sweep, not the max.

### Gaps
- Did not fetch the FreqAI docs this session. From prior knowledge (unverified here), FreqAI retrains models on a sliding window during backtests (`train_period_days` / `backtest_period_days`), which is a form of walk-forward; confirm at https://www.freqtrade.io/en/stable/freqai/ before relying on it.
- No systematic, audited survey of freqtrade live P&L exists; only anecdotes.

---

## Q3. Passivbot: grid/martingale logic on perps, optimizer, honest live results

### Takeaway
Passivbot is a contrarian perp "market maker" that is really a trailing martingale/grid: it averages into losing positions under wallet-exposure caps and realises losses via an "unstuck" mechanism. Its backtester replays **1-minute candles** (no book, no queue). The author's own 2024 edit on the original "Live Results" thread is the most honest data point: early high daily returns "are not sustainable" and "liquidation is almost guaranteed in the medium to long term".

### Cited Findings
- Self-description: Python + Rust bot on perpetual futures (Bybit, OKX, Bitget, Bitunix, GateIO, Binance, Kucoin, Hyperliquid, WEEX, Lighter); "contrarian market maker" using price bands, EMA context and risk controls; does not predict price [strong as self-description] — https://github.com/enarjord/passivbot
- Default strategy `trailing_martingale`: small entry, adds as price moves against it subject to exposure limits; closes at configured markup or via trailing; also `ema_anchor`; `trailing_grid_v7` deprecated. v8 is a breaking config/strategy release [strong] — https://github.com/enarjord/passivbot
- Order planning is a shared Rust orchestrator used by both live and backtest [strong] — https://github.com/enarjord/passivbot
- "Forager" picks which markets may open positions by relative volume, EMA readiness and 1m log-range volatility; "Unstucking" realises small losses on stuck positions, bounded so balance doesn't fall below a set % under past peak [strong] — https://github.com/enarjord/passivbot
- Risk: uses unleveraged wallet balance; `wallet_exposure = position_notional / unleveraged_balance`; `wallet_exposure_limit` caps adds; per-position limit = total / n_positions; exchange leverage must exceed total long+short WEL [strong] — https://github.com/enarjord/passivbot/blob/master/docs/risk_management.md
- Backtester "replays historical 1 minute candles" (OHLCV .npz/.npy) [strong] — https://github.com/enarjord/passivbot/blob/master/docs/backtesting.md
- Optimizer: multi-objective evolutionary algorithm (DEAP backend; pymoo NSGA-II for <=3 objectives, NSGA-III for >3), "suite" mode runs a config across multiple scenarios (date ranges, coin sets, exchanges), optional GPU/CUDA [strong] — https://github.com/enarjord/passivbot/blob/master/docs/optimizing.md
- Original "Live Results" issue #7 (2021-01-14): author initially reported live bots "making on average between 4 and 15% a day"; a 35-day aggressive backtest claimed "gain 1669.4%". Author's later edit dated 2024-06-05 at the top of that comment: "The results indicated below are not sustainable. While such gains are possible for a week or even a month when markets are favorable, liquidation is almost guaranteed in the medium to long term." [strong — primary, by the author] — https://github.com/enarjord/passivbot/issues/7
- Same thread: author explains maker rebate economics (Bybit then -0.025% maker vs Binance +0.018%) and that profit requires buy_vwap <= sell_vwap with post-only orders [strong] — https://github.com/enarjord/passivbot/issues/7
- Repo has a `docs/equity_hard_stop_loss*.md` family (hard stop on equity drawdown) — indicates hard equity stops were added after the fact [strong that docs exist; inference about motivation is weak] — https://github.com/enarjord/passivbot/tree/master/docs

### Inferences
- Passivbot's "market making" is inventory-accumulating mean reversion with martingale sizing; the P&L profile is many small wins plus rare large drawdowns/liquidations — the opposite of a delta-neutral touch MM. Not a model for our bot; useful only as a cautionary tale and for its exposure-limit vocabulary.
- 1-minute-candle backtests cannot capture adverse selection on passive fills; any claimed edge there is unmeasurable at our time scale.

### Gaps
- gh issue searches for "backtest live", "liquidated", "drawdown loss" returned nothing useful; Telegram community summaries are not accessible read-only. No systematic live-results dataset found.

---

## Q4. OctoBot and Jesse: MM/grid features, backtest assumptions

### Takeaway
OctoBot has a simple "Market Making Trading Mode" (N bids/asks between a min and max spread around a reference price, optionally taken from a more liquid exchange) aimed at liquidity provision for small tokens; docs say nothing about inventory skew or adverse selection. Jesse is a candle-based directional framework with good research hygiene features (Optuna optimise, Monte Carlo trade shuffling and candle perturbation, rule significance tests) but no MM/order-book simulation.

### Cited Findings
- OctoBot MM mode parameters: bids/asks count, min spread (% between best bid and best ask), max spread (% between lowest bid and highest ask), reference exchange ("should be a very liquid exchange to avoid arbitrage opportunities"). Book is re-adapted when reference price changes or orders fill/cancel; on full replacement orders are cancelled one at a time [strong] — https://oss.octobot.online/guides/strategies/trading-modes/market-making-trading-mode
- Docs page contains no information on inventory skew, adverse selection, or MM backtesting support [strong, by absence] — same URL
- Separate repo/product "OctoBot Market Making" targets MEXC, Bitmart, Binance and 15+ exchanges, framed as liquidity provision with a configurable reference price [marketing] — https://github.com/Drakkar-Software/OctoBot-market-making ; https://market-making.octobot.cloud/en/guides/starting-your-market-making-bot
- OctoBot trading modes also include DCA, grid, AI and TradingView-signal modes [strong] — https://www.octobot.cloud/en/guides/octobot-trading-modes/trading-modes
- Jesse: Python framework; multi-timeframe/multi-symbol backtests "without look-ahead bias"; Optuna optimise with Ray parallelism; Monte Carlo via "trade-order shuffling" and "candles-based" simulations; rule significance tests; built-in scikit-learn ML pipeline (`record_features`/`record_label`); Rust-powered indicators; Jesse MCP for AI assistants [strong as feature list; "highly accurate" claims marketing] — https://github.com/jesse-ai/jesse
- Jesse has no GitHub releases endpoint (404) despite active pushes (2026-11-23) [strong] — https://github.com/jesse-ai/jesse

### Inferences
- OctoBot MM mode is a static ladder around a reference price — essentially what we have minus skew. With a lead-venue reference price it resembles our S3-E03 experiment; it offers no evidence that this works at retail fees on BTC/ETH majors (its target users are token projects buying liquidity).
- Jesse's Monte Carlo trade-shuffle and significance-test ideas are portable to our analysis of per-fill markouts (bootstrap the per-fill P&L to get a CI on the -1 to -1.5 bps mean).

### Gaps
- Did not verify OctoBot's backtesting engine assumptions (candle-based is likely but not confirmed in this session). No live-results evidence for either.

---

## Q5. Tardis / Crypto Lake / Cryptofeed / CCXT: data availability, granularity, cost, use in MM backtests

### Takeaway
Tardis.dev is the standard source of tick-level crypto L2 (incremental_book_L2 rebuilt from exchange WS), trades, top-25 snapshots, quotes, derivative tickers and liquidations, with **first day of every month free** for every exchange and data type. Paid plans are hundreds to thousands of USD per month. hftbacktest ships a Tardis converter, so Tardis -> hftbacktest is the established open-source path for queue-aware MM backtests. Crypto Lake is cheaper/simpler (20-level snapshots, trades, 10 exchanges, parquet-style Python API) but not full incremental depth per its homepage. Cryptofeed is a recorder/normaliser, not a data vendor.

### Cited Findings
- Tardis historical data is sourced from real-time exchange WebSocket APIs, available exchange-native via raw replay API and normalised via CSV [strong] — https://docs.tardis.dev/faq/data
- CSV data types include `incremental_book_L2` (per-level price/amount updates) [strong] — https://docs.tardis.dev/downloadable-csv-files/data-types ; reconstruction from snapshots + updates documented — https://docs.tardis.dev/faq/order-books
- Free: "Data for the first day of each month is free for every exchange and data type, as CSV files and through the raw data replay API, without a Data API key" [strong] — https://docs.tardis.dev/faq/billing-and-subscriptions
- Plans: Academic (university email) and Solo -> CSV downloads; Professional adds raw replay API, tardis-machine, instrument metadata API, 1 API key; Business adds all history and up to 10 keys. History depth: yearly 4 years (Business: all, back to 2019-03-30), quarterly 12 months, monthly 4 months; bank transfer adds history; no one-off purchases [strong] — https://docs.tardis.dev/faq/billing-and-subscriptions
- Pricing page snippet shows two price rows for the four tiers: $450 / $900 / $1,350 / $3,500 per month and $650 / $1,200 / $2,200 / $6,000 per month, a "$300 minimum order", and 20 TB monthly download quota (60 TB for Business). Which row is yearly vs monthly billing is not clear from the snippet; likely the lower row is yearly-billed [weak — interpretation of a scraped snippet] — https://tardis.dev/
- tardis-machine / tardis-node / tardis-python are actively released (all pushed 2026-11-25..27) [strong] — https://github.com/tardis-dev/tardis-machine ; https://github.com/tardis-dev/tardis-node ; https://github.com/tardis-dev/tardis-python
- hftbacktest includes `py-hftbacktest/hftbacktest/data/utils/tardis.py` (reads Tardis trades + incremental_book_L2 with `timestamp` and `local_timestamp`, builds depth/trade/snapshot events, then `correct_event_order`/`validate_event_order`/`correct_local_timestamp`) and an example `2_download_tardis.py`; other converters exist for Binance futures, Binance and Bybit historical market data, and Databento; no Crypto Lake converter found in the tree [strong] — https://github.com/nkaz001/hftbacktest/tree/master/py-hftbacktest/hftbacktest/data/utils
- hftbacktest also ships its own `collector` (Rust) for Binance spot/USDM/COINM and others to record your own feed [strong] — https://github.com/nkaz001/hftbacktest/tree/master/collector
- Crypto Lake homepage: "7 high-frequency data types" incl. tick trades, 1m candles, open interest, funding rates, and depth snapshots with 20 levels per side across 10 exchanges; "millisecond detail"; Python/Pandas oriented [strong as vendor description; pricing not shown in scrape] — https://crypto-lake.com/
- lake-api client repo is small (75 stars) and last pushed 2025-11-02 [strong] — https://github.com/crypto-lake/lake-api
- Cryptofeed: normalised WS feed handler for many exchanges, channels incl. L1_BOOK, L2_BOOK, trades, ticker; synthetic NBBO across e.g. Coinbase/Kraken/Gemini; pluggable backends to store data [strong] — https://github.com/bmoscon/cryptofeed
- CCXT: unified REST (and pro WS) API over 100+ exchanges, MIT, very active (v4.5.94, 2026-11-23) [strong for activity] — https://github.com/ccxt/ccxt ; Passivbot uses CCXT for exchange integration (it has a `ccxt_upgrade` runbook and uses bounded CCXT candle requests for Lighter) [strong] — https://github.com/enarjord/passivbot/blob/master/docs/backtesting.md

### Inferences
- Cheapest credible path for us: use Tardis free first-of-month days for Binance, Coinbase and Kraken spot BTC/ETH (12 days/year of full incremental L2 + trades, with `local_timestamp`) -> hftbacktest converter -> queue-aware backtest of our touch quoting, and compare against our own recorded TimescaleDB feed for the same days. That cross-validates our recorder and our fill model with zero spend.
- Crypto Lake's 20-level snapshots are fine for cross-venue fair-value/lead-lag and funding/basis research but too coarse for queue position at the touch.
- Cryptofeed is an option for a Python-side recorder (NBBO across our three venues), but we already record in Rust; its value is mainly as a reference for venue-specific book-sync quirks.

### Gaps
- Exact current Tardis prices per billing interval and per-exchange plans not confirmed (pricing page 404 at /pricing; homepage snippet ambiguous).
- Crypto Lake pricing tiers and whether it offers incremental deltas (it has historically advertised a "book_delta_v2" table) not confirmed this session.
- No sourced examples found of other public projects publishing MM backtest results on Tardis data beyond hftbacktest's own examples.

---

## Q6. Funding-rate / basis arbitrage open-source bots: what they do, evidence of returns

### Takeaway
Open-source funding-arb code is mostly scanners and research prototypes; the largest repos are either detectors that explicitly do not trade, or vendor infrastructure. None of the repos looked at publish audited live returns. The strategy is simple (delta-neutral spot-long/perp-short or cross-venue perp/perp); the work is in execution, margin and basis-risk management.

### Cited Findings
- GitHub search "funding rate arbitrage" by stars (2026-11-28): godzilla-foundation/godzilla-community (393, pushed 2026-10-25; C++/Python infra for funding arb and MM); aoki-h-jp/funding-rate-arbitrage (315, last push 2023-11-05); 50shadesofgwei/funding-rate-arbitrage (186, 2025-07-29; "delta-neutral funding rate arbitrage searcher"); pendle-finance/arbitrage-with-crossex (97, 2026-11-27; CrossEx + Boros); ksmit323/funding-rate-arbitrage (84, 2024; hackathon project); IrakliXYZ/ARBOT (37, 2021; spot-futures); supervik/funding-rate-arbitrage-scanner (29); counterfactual5/funding-arb (13, 2026-11-27; cash-and-carry and perp spread, CEX + perp DEX) [strong for metadata] — https://github.com/search?q=funding+rate+arbitrage&type=repositories&s=stars
- aoki-h-jp/funding-rate-arbitrage detects funding divergence across Binance, Bybit, OKX, gate.io, CoinEx, Bitget and states: "This library does not include the feature to perform automatic funding rate arbitrage." [strong] — https://github.com/aoki-h-jp/funding-rate-arbitrage
- godzilla.dev: claims median tick-to-trade ~125 microseconds, "not a retail trading bot", designed for co-location, Apache 2.0 with an enterprise tier [marketing — benchmark is self-reported, single-host] — https://github.com/godzilla-foundation/godzilla-community
- Search for "basis trade crypto bot" returned no repositories; "grid trading bot crypto" search returned nothing in this run [strong, absence only] — gh search repos
- Passivbot author's maker-fee arithmetic shows how sensitive thin-edge strategies are to fee tier (Bybit rebate vs Binance fee flips net P&L) [strong] — https://github.com/enarjord/passivbot/issues/7

### Inferences
- For a retail operator, funding/basis carry is the most testable of the "beyond MM" ideas because it needs only funding history, spot/perp prices and fee schedules (Crypto Lake and Tardis both carry funding/derivative ticker data). Costs to model: entry/exit taker fees on both legs (4 legs per round trip), borrow/margin, basis move at entry/exit, venue/counterparty risk. A 1-day-a-month free Tardis sample is not enough here; funding needs long continuous history (exchange REST funding history is free and sufficient).
- Absence of published live results in these repos is itself informative: treat any returns claim as unverified.

### Gaps
- Did not read 50shadesofgwei or counterfactual5 code; no live performance evidence found for any funding-arb repo. Hummingbot and NautilusTrader (both large and active, listed in the maturity table) are presumably covered by another researcher and were not analysed here.
