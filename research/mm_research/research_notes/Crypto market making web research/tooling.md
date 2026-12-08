# Open-source crypto market-making / HFT frameworks and backtesters (web/docs view)

Scope: official docs, blogs, write-ups and user reports (not code). Tags: [strong] = primary doc or source states it directly; [weak] = secondary source, single anecdote, or my reading of an incomplete page; [marketing] = vendor self-promotion or an inference not backed by data.

Context for the reader: our bot assumes first-in-queue paper fills and loses about 1-1.5 bps per fill to adverse selection. The most important finding: both serious open-source simulators (hftbacktest and NautilusTrader) default to putting your order at the back of the displayed queue. They advance it deterministically on trades at your price and either never (risk-averse) or probabilistically (prob model) on depth decreases. No serious tool assumes first-in-queue.

## 1. hftbacktest (nkaz001): queue, latency, fill models, GLFT and grid tutorials, data needs

### Takeaway
hftbacktest is the most complete open-source tool for an honest MM backtest on L2 crypto data. It provides queue models (risk-averse; probabilistic power/log), separate feed and order latency (interpolated from real or synthetic latency files), partial or no-partial fill exchanges, and maker/taker fee models. Its own GLFT tutorial on Binance Futures shows the unadjusted model losing (-2.06%/day). The profitable variants rely mainly on the 0.5 bp maker rebate, which a spot MM on Binance/Coinbase/Kraken would not have at retail tiers.

### Cited Findings
**Exchange / fill models**
- [strong] NoPartialFillExchange (default): a buy fills when its price >= best ask, or > a sell trade price. At the queue front it also fills when its price equals the sell trade price. Taker orders fill fully at the best price regardless of size (unrealistic for big size). — [hftbacktest Order Fill](https://hftbacktest.readthedocs.io/en/latest/order_fill.html)
- [strong] PartialFillExchange: when the order is at the queue front and a trade prints at its price, it fills partially by the remaining trade quantity. Taker orders walk the book depth. — [hftbacktest Order Fill](https://hftbacktest.readthedocs.io/en/latest/order_fill.html)
- [strong] The backtest replays market data and "no market impact is considered". Your orders do not change the simulated market. — [order_fill.rst source](https://hftbacktest.readthedocs.io/en/latest/_sources/order_fill.rst.txt)
- [strong] It supports Market-By-Price (L2) data out of the box. L3/MBO is not supported by default, but custom L3 queue models can be written by implementing the Rust `L3QueueModel` trait. — [hftbacktest Order Fill](https://hftbacktest.readthedocs.io/en/latest/order_fill.html)

**Queue models**
- [strong] RiskAverseQueueModel: the most conservative model. Depth decreases (cancels) are assumed to happen at the tail, so the position advances only when a trade occurs at the order's price. — [hftbacktest Order Fill](https://hftbacktest.readthedocs.io/en/latest/order_fill.html)
- [strong] ProbQueueModel: a decrease in quantity can happen both ahead of and behind your position, with a probability, so the position advances probabilistically. Variants: PowerProbQueueFunc (exponents 1/2/3, plus "2" and "3" variants) and LogProbQueueFunc (f = log(1+x), whose profile depends on total level quantity). Constraints: probability is 0 at the head and 1 at the tail. — [hftbacktest Order Fill](https://hftbacktest.readthedocs.io/en/latest/order_fill.html); [order_fill.rst](https://hftbacktest.readthedocs.io/en/latest/_sources/order_fill.rst.txt)
- [strong] The prob model is implemented "as described in" Rigtorp (2013) and a quant.SE thread. — [order_fill.rst](https://hftbacktest.readthedocs.io/en/latest/_sources/order_fill.rst.txt)
- [strong] Rigtorp's method:
  - Initial estimate V = displayed size Q at your price when you send the order (or at ack, or the average of the two). If the feed later shows your own size S added, set V = Q - S.
  - Fills at P: V <- max(V + dQ, 0) (deterministic).
  - Cancels: V <- max(V + p*dQ, 0), with p = f(V) / (f(V) + f(max(Q - S - V, 0))). f is increasing, e.g. ln(1+x) or identity, and should ideally be estimated from your own fill data. — [Rigtorp, Estimating order queue position](https://rigtorp.se/2013/06/08/estimating-order-queue-position.html)
- [strong] The probability queue model tutorial compares SquareProbQueueModel (`power_prob_queue_model(2)`), LogProbQueueModel2 and PowerProbQueueModel3 (`power_prob_queue_model3(3)`) on 100 assets for one day (2023-07-31). Its stated goal is to compare backtests with live trading and pick the model that fits. Setup: real live order latency (`intp_order_latency(live_order_latency_20230731)`), maker rebate -0.005% / taker 0.07%, ~$100 per order, 20 grid levels, gamma = 0.00005. Results appear only as plots (daily Sharpe in the legend); the text gives no numeric conclusion. — [Probability Queue Models tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/Probability%20Queue%20Models.html)

**Latency models**
- [strong] Feed latency = local_ts - exch_ts per event. Order latency is split into entry latency (local to matching engine) and response latency (back to local). — [Order Latency Data tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/Order%20Latency%20Data.html)
- [strong] With no real order-latency data, it generates order latency as a multiple of feed latency plus an offset: entry = mul_entry*feed + off, resp = mul_resp*feed + off. Example values: mul_entry = 4, mul_resp = 3, offsets 0. The data is resampled to ~1 s (27.5M rows to 86,394). The output columns are req_ts / exch_ts / resp_ts, which the interpolated order-latency model consumes. The doc admits latency "isn't inherently proportional" to feed latency. — [Order Latency Data](https://hftbacktest.readthedocs.io/en/latest/tutorials/Order%20Latency%20Data.html)
- [strong] Preferred source: measure real latency from live trading, or by submitting unfillable (non-marketable) orders and cancelling them. — [Order Latency Data](https://hftbacktest.readthedocs.io/en/latest/tutorials/Order%20Latency%20Data.html)

**GLFT market-making + grid tutorial (Binance Futures)**
- [strong] Data:
  - ETHUSDT, 2022-10-03 to 2022-10-07, with an EOD snapshot from 2022-10-02. Tick 0.01, lot 0.001.
  - LTCUSDT, 2023-07-01 to 07-05.
  - Assumptions: power prob queue model (exponent 2), interpolated order latency, no partial fills, maker -0.005% / taker 0.07%, GTX post-only, qty 1, max position ±20. — [GLFT tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/GLFT%20Market%20Making%20Model%20and%20Grid%20Trading.html)
- [strong] Parameter fitting:
  - Market-order arrival depth is sampled every 100 ms over a 10-min window and turned into counts per second.
  - A log-linear regression gives A and k. Full range: A = 0.843, k = 0.0170. First 70 ticks only: A = 2.986, k = 0.0424 (the tutorial uses this shallow fit).
  - sigma = std of mid changes scaled to ticks per sqrt(s), about 10.7.
  - gamma = 0.05, xi = gamma, Delta = 1.
  - A, k and sigma are re-fit every 5 s on a trailing 10-min window.
  - Initial half spread ≈ 20.5 ticks, skew ≈ 9.8 ticks per unit of inventory. Only ~1.86% of market trades would reach that depth. — [GLFT tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/GLFT%20Market%20Making%20Model%20and%20Grid%20Trading.html)
- [strong] Results — [GLFT tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/GLFT%20Market%20Making%20Model%20and%20Grid%20Trading.html):

  | Variant | Period | Sharpe | Return | Max DD | Trades/day |
  |---|---|---|---|---|---|
  | GLFT, unadjusted | ETH, 1 day | -246 | -2.06% | | ~13.6k |
  | GLFT, adj2 = 0.05 | ETH, 1 day | 1.2 | +0.036% | 0.48% | ~11k |
  | GLFT, adj2 = 0.05 | ETH, 5 days | 16.3 | +3.11% | 0.98% | ~9.5k |
  | GLFT grid (20 levels/side) | ETH, 5 days | 19.8 | +5.59% | 0.74% | ~5.9k |
  | GLFT grid | LTC, 5 days | 17.2 | +12.25% | 3.30% | ~3.4k |

- [strong] The author says profits come mainly from maker rebates earned through high volume from continuous quoting. The adjusted 1-day result was about breakeven even with the rebate, described as the "best case". The 0.005% rebate is the highest MM rebate tier on Binance Futures. — [GLFT tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/GLFT%20Market%20Making%20Model%20and%20Grid%20Trading.html)
- [strong] Queue-based MM on a large-tick asset, CRVUSDT (Jul-Aug 2024): tick ≈ 38 bps, versus ≈ 0.018 bps on BTCUSDT; 0.5 bp rebate; power prob queue model. Book-pressure skew: SR 16.4, ~107 trades/day, return/trade 0.00152. Pure queue-based quoting (join the BBO, back off a tick when BBO queue < 250k on the risky side): ~1,841 trades/day, higher return, larger DD, return/trade ~12x lower. The authors stress that queue position matters more on large-tick assets. — [Queue-Based MM in Large Tick Size Assets](https://hftbacktest.readthedocs.io/en/latest/tutorials/Queue-Based%20Market%20Making%20in%20Large%20Tick%20Size%20Assets.html)

### Inferences
- For BTC/ETH spot (tiny tick relative to price, e.g. 0.018 bps on BTCUSDT), the queue at a single price level is short-lived, and fills come mostly from price moving through your level. That is the adverse-selection case. A first-in-queue assumption overstates both fill count and fill quality.
- The tutorial numbers (Sharpe 16-20) depend on the -0.5 bp rebate. On our venues, at retail tiers, makers pay fees rather than earn rebates, so these results do not transfer. Our measured -1 to -1.5 bps/fill from adverse selection is consistent with the tutorial's "breakeven even with rebate" day.
- Recommended setup for our honest backtest: start with RiskAverse (lower bound) and PowerProb(2 or 3) (central estimate), measure the gap between them, and calibrate f against live/paper fill-rate data, as the probability-queue tutorial does.

### Gaps
- The exact f(x) formulas for PowerProbQueueFunc2/3 and LogProbQueueFunc2 sit in images or docs.rs pages I did not fetch.
- The ConstantLatency vs IntpOrderLatency API details were not on the pages fetched. The tutorial confirms only `intp_order_latency(...)` use.
- No independent user report of live P&L from hftbacktest-derived strategies was found.

## 2. Hummingbot: strategies, defaults, backtesting, and reported user results

### Takeaway
Hummingbot's V1 PMM and Avellaneda strategies have mostly simple defaults (inventory target 50%, filled_order_delay 60 s, 200-tick volatility/intensity buffers). V2 controllers (pmm_simple, etc.) are backtested on candles (1 s at best), which cannot model queue position or adverse selection at the bps level. Evidence on real profitability is anecdotal. Hummingbot's own "is it working" study inferred profit from retention rather than measuring it, and user write-ups describe tight-spread bots being run over by fast moves.

### Cited Findings
**Pure Market Making (V1) defaults** — [Hummingbot PMM docs](https://hummingbot.org/strategies/v1-strategies/pure-market-making/)
- [strong] bid_spread, ask_spread, order_refresh_time and order_amount have no default (the user must set them).
- [strong] inventory_skew_enabled = False, inventory_target_base_pct = 50, filled_order_delay = 60 s, hanging_orders_enabled = False (hanging_orders_cancel_pct = 10), order_refresh_tolerance_pct = 0, minimum_spread = -100 (disabled), price_ceiling = -1, ping_pong_enabled = False, order_levels = 1.

**Avellaneda market making (V1) defaults** — [Hummingbot Avellaneda docs](https://hummingbot.org/strategies/v1-strategies/avellaneda-market-making/)
- [strong] risk_factor (gamma) and order_amount_shape_factor (eta) are computed if not set. The doc says common gamma values are 1-20.
- [strong] min_spread = 0, inventory_target_base_pct = 50, volatility_buffer_size = 200, trading_intensity_buffer_size = 200, order_optimization_enabled = True, max_order_age = 1800 s, order_refresh_tolerance_pct = 0, filled_order_delay = 60, add_transaction_costs = False, order_levels = 1, hanging_orders_mode = False.
- [strong] Alpha/kappa (intensity) come from a `trading_intensity` indicator. Volatility comes from `instant_volatility` (tick-to-tick deviation). Only snapshots that differ from the previous one count as ticks, and no orders are placed until both buffers are full, so startup can exceed 200 s. The formulas are not given in the docs.

**V2 controllers and backtesting**
- [strong] V2 controllers are modular sub-strategies run via `v2_with_controllers`. Executors include Position, DCA, Grid, TWAP, XEMM and LP. — [Hummingbot V2 strategies](https://hummingbot.org/strategies/v2-strategies/)
- [strong] For PMM Simple V2, executor_refresh_time (the time before inactive orders are replaced) defaults to 300 s. — [Hummingbot blog: Dashboard tutorial PMM Simple V2](https://hummingbot.org/blog/dashboard-tutorial-pmm-simple-v2/)
- [strong] The Condor backtest simulates a controller config against historical candles and offers 1m/5m/15m/1h resolutions. The docs say to use it for parameter sensitivity, not to predict live results. — [Condor backtesting](https://condor.hummingbot.org/bots/backtesting)
- [weak] The Hummingbot podcast says MM strategies need 1-second candles. A source-tree script (backtest_pmm_mister.py) defaults to 1 s resolution. — [Bot Pod ep. 4 backtesting](https://hummingbot.substack.com/p/the-bot-pod-episode-4-backtesting); [Condor podcast ep4](https://condor.hummingbot.org/podcast/ep4)

**Reported results**
- [strong] The "$ONE Makers" study (Jul 1 - Sep 4, 2019) had 68 participants, 143k fills, $6.4M volume, and an average fill of about $44. The top 10 made 88% of volume. ~40% of new users were still running after one month. Hummingbot "can't inspect the trading performance of our users directly" and inferred profitability from retention plus two interviews. $ONE fell ~60% during the period. — [Hummingbot blog: Does community-based MM work](https://hummingbot.org/blog/does-community-based-market-making-work/)
- [marketing] The same post concludes ordinary people can successfully run MM bots, an inference with no P&L data behind it. — [same](https://hummingbot.org/blog/does-community-based-market-making-work/)
- [weak] User write-up (Jul 2021): a Hummingbot liquidity-mining bot quoting tight spreads in front of the book on an illiquid pair lost ~$300 (~20% of $1,500) when price swung 20% in 20 minutes. It repeatedly bought high and sold low via fast taker sweeps, erasing two weeks of rewards. The author says volatility-adjusted spreads could not react in time and recommends paper trading 2-3 days and then small live tests, because paper misses latency. — [CryptoQuants Substack: How I lost 20% in 20 minutes](https://thecryptoquant.substack.com/p/how-i-lost-20-in-20-minutes)
- [weak] A Hummingbot-hosted miner interview reports early losses in volatile markets, later offset by combining LM rewards with bot P&L. — [Interview with liquidity miner David Salter](https://hummingbot.org/blog/interview-with-liquidity-miner-david-salter/)
- [strong] Hummingbot's academy lists "Hummingbot is a money printer" and "an optimal config that prints money exists" as beginner misconceptions. — via search snippet of [Top Beginner Misconceptions](https://hummingbot.org/academy-content/top-beginner-misconceptions-about-market-making/) (page redirected; full text not fetched)

### Inferences
- Retail Hummingbot MM profitability historically leaned on liquidity-mining rewards (paid per fill), not on the spread itself. That matches our finding that the raw spread is eaten by adverse selection.
- Hummingbot's backtesting has no queue model and no meaningful latency model, so it is not useful for our bps-level question.

### Gaps
- No Reddit r/hummingbot or r/algotrading thread with systematic P&L was retrieved; search returned only Hummingbot-owned pages.
- The parameter lists for pmm_dynamic and dman_maker_v2 were not retrieved.
- Liquidity-mining reward totals and APRs were not found.

## 3. Other frameworks: NautilusTrader, Barter-rs, and the rest

### Takeaway
NautilusTrader has the most explicit documented displayed-queue tracking (queue_position=True). It works on L1/L2/L3 including MBO, advances on trades and on depth decreases capped at the displayed size, has a liquidity_consumption flag, and documents its limitations. Barter-rs offers a simulated exchange, but I found no documentation of a queue model. Freqtrade, Jesse, OctoBot and Lean were not verified in this pass.

### Cited Findings
**NautilusTrader**
- [strong] Trade-based execution: with venue `trade_execution=True`, trade ticks can fill resting passive orders. Fill size is min(order leaves_qty, trade size). With `liquidity_consumption=True`, fills from the same trade share one counter so they cannot exceed the trade size. With it off, one trade can fill several orders. — [Nautilus trade execution](https://nautilustrader.io/docs/latest/concepts/backtesting/trade-execution/)
- [strong] With `queue_position=True` (plus trade_execution), each LIMIT order snapshots the same-side displayed size at its price on acceptance. Then:
  - Same-side trades at that price reduce the quantity ahead. Example: 100 ahead, sells of 80 then 30, leaves 10 available to fill.
  - An L2/L3 UPDATE caps quantity ahead at the new displayed size. A DELETE clears it.
  - L3 MBO per-order deletes and size reductions advance the queue by exactly that order's size.
  - New liquidity never moves you back.
  - A price modify resets priority (`order_priority_reset_policy` default PRICE_CHANGE). — [Nautilus trade execution](https://nautilustrader.io/docs/latest/concepts/backtesting/trade-execution/)
- [strong] Stated limitations: LIMIT orders only; queue estimates are independent per order; history cannot show hidden orders or venue priority rules; NO_AGGRESSOR trades reduce both sides (optimistic); consumption tracking estimates size, not priority; a print proves liquidity only momentarily. `prob_fill_on_limit` is offered as a probabilistic alternative. — [Nautilus trade execution](https://nautilustrader.io/docs/latest/concepts/backtesting/trade-execution/); [Fill prices and matching](https://nautilustrader.io/docs/latest/concepts/backtesting/fill-prices-and-matching/)
- [weak] A third-party prediction-market project built on Nautilus calls its queue tracking a heuristic rather than true queue reconstruction. — [evan-kolberg execution modeling](https://evan-kolberg.github.io/prediction-market-backtesting/execution-modeling/)

**Barter-rs (Rust)**
- [strong] Self-described as a Rust framework for live, paper and backtest systems. barter-execution provides a "feature rich simulated exchange". — [lib.rs barter-execution](https://lib.rs/crates/barter-execution); [docs.rs barter](https://docs.rs/crate/barter/0.12.5/source/src/lib.rs)
- [weak] No documentation of queue-position or latency modelling was found. — same sources

**Other**
- [weak] The Flox (C++) backtest has a queue-simulation mode in which trades at a level consume queue-ahead first and then fill the order. — [Flox queue simulation](https://flox-foundation.github.io/flox/reference/api/backtest/queue_simulation/)

### Inferences
- NautilusTrader's rule (cap the queue at displayed size on decreases) is more optimistic than hftbacktest's RiskAverse and roughly comparable to the prob models at the extreme. When the level shrinks below your queue estimate, the queue ahead is forced down. That is a reasonable middle model to port into our Rust bot.

### Gaps
- Defaults for NautilusTrader's LatencyModel and FillModel (prob_fill_on_limit, prob_slippage) were not retrieved; the fill-models page returned 404.
- Freqtrade, Jesse, OctoBot, Lean/QuantConnect crypto, mm-toolbox, and the Kraken/Coinbase sample MM bots were not researched in this pass (tool-call budget). The writer should not make claims about them from these notes.

## 4. Best practices for MM backtesting (queue estimation, latency injection, calibration)

### Takeaway
The documented consensus:
1. Start at the back of the displayed queue (displayed size at your price when you send or ack the order).
2. Advance deterministically on trades at your price.
3. Advance on cancels either not at all (conservative) or with a probability that depends on how much volume is ahead vs behind.
4. Model feed latency and order latency separately, ideally from measured live round trips.
5. Calibrate the queue function against live fills.

### Cited Findings
- [strong] The back-of-queue initialisation and the probabilistic cancel update are Rigtorp's formulas (see section 1). He recommends fitting f from your own fills. — [Rigtorp 2013](https://rigtorp.se/2013/06/08/estimating-order-queue-position.html)
- [strong] Run a conservative bound (cancels only at the tail) alongside the probabilistic models. — [hftbacktest Order Fill](https://hftbacktest.readthedocs.io/en/latest/order_fill.html)
- [strong] Calibrate the queue model by comparing backtests with live trading and choosing the best-fitting model. — [Probability Queue Models tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/Probability%20Queue%20Models.html)
- [strong] Measure latency with unfillable orders (place and cancel non-marketable orders) or from live logs. Model entry and response latency separately from feed latency. — [Order Latency Data](https://hftbacktest.readthedocs.io/en/latest/tutorials/Order%20Latency%20Data.html)
- [strong] Do not let one trade print fill more than its size across your orders (liquidity consumption). Treat trade-through fills as opportunistic. — [Nautilus trade execution](https://nautilustrader.io/docs/latest/concepts/backtesting/trade-execution/)
- [weak] Paper trading misses latency and errors, so do a small live test before scaling. — [CryptoQuants Substack](https://thecryptoquant.substack.com/p/how-i-lost-20-in-20-minutes)

### Inferences
- For our bot: replace first-in-queue with the Rigtorp/hftbacktest model and log markouts (mid at +1 s / +5 s / +30 s after each fill). Then compare the paper-vs-backtest fill rate per distance-to-touch to calibrate f.
- Latency: our venues are not co-located. Inject feed latency from our recorded local_ts - exch_ts, plus order latency equal to a multiple of feed latency until we have live ack data. The unfillable-order probe is a live venue call, so it is out of scope under our paper-only rule without the user's yes.

### Gaps
- I found no published markout or fill-probability calibration numbers for BTC/ETH spot on Binance, Coinbase or Kraken.

## 5. Historical L2/L3 data sources and costs

### Takeaway
Tardis.dev covers tick-level L2 incremental book, trades and quotes for Binance, Coinbase and Kraken in one schema, with free first-of-month samples and a no-card trial. Its price list was not retrievable as text. Binance's free public dumps (data.binance.vision) cover trades, aggTrades and klines for spot, with no full spot L2 depth. Binance's tick-level futures order book data requires a VIP 1+ account.

### Cited Findings
- [strong] Tardis data plans: Perpetuals / Options / Spot / Derivatives / All Exchanges (incl. Coinbase). All data types (trades, order book, quotes, funding, liquidations) are in every plan. — [Tardis billing FAQ](https://docs.tardis.dev/faq/billing-and-subscriptions)
- [strong] Tardis subscription types:
  - Academic and Solo: CSV only.
  - Professional and Business: add the raw replay API, tardis-machine and instruments metadata. Business has up to 10 API keys.
  - History windows: monthly 4 months, quarterly 12 months, yearly 4 years. Business yearly goes back to 2019-03-30.
  - Academic needs a university email, is quarterly/yearly only, and is "no discounts" per se.
  - Prices appear only in the order form (tardis.dev/#order). — [Tardis billing FAQ](https://docs.tardis.dev/faq/billing-and-subscriptions)
- [strong] Tardis free data: the first day of every month, for all exchanges and data types (CSV and replay API, no key). Trial: one month of access to days 1-10 of the previous month for all exchanges, 60 GB, no payment details. Data transfer is not charged per GB. — [Tardis billing FAQ](https://docs.tardis.dev/faq/billing-and-subscriptions)
- [strong] The official binance-public-data README lists aggTrades, klines (1s-1mo) and trades for spot, USD-M and COIN-M. It does not mention spot L2 depth. Spot timestamps are in microseconds from 2025-01-01. — [binance-public-data](https://github.com/binance/binance-public-data/)
- [weak] A third-party doc says data.binance.vision publishes bookTicker (BBO per update) for spot and futures, and bookDepth only for USD-M futures. It describes bookDepth as top-20 levels; this is unverified, and my recollection is that the futures bookDepth files are percentage-band depth aggregates instead. — [Flox: import Binance book archive](https://flox-foundation.github.io/flox/how-to/import-binance-book-archive/); [binance-datatool](https://pypi.org/project/binance-datatool/0.1.0/)
- [strong] Binance's futures order book history (S_Depth snapshots, BTCUSDT only, since Jan 2020; T_Depth tick-level, all symbols, since Jul 2020) requires a Futures account and VIP 1+, via API. — [Binance FAQ: download historical market data](https://www.binance.com/en-BH/support/faq/how-to-download-historical-market-data-on-binance-5810ae42176b4770b880ce1f14932262)

### Inferences
- The cheapest honest route for our BTC/ETH spot backtest is to record our own L2 diffs plus trades from the three public WS feeds (we already ingest them). Tardis free first-of-month days serve as a cross-check, and a Solo/Academic CSV plan if more history is needed. Coinbase's full channel gives L3 (order-level) data, which would allow exact queue tracking with an MBO model (Nautilus supports this; hftbacktest needs a custom L3QueueModel). I did not verify Tardis coverage of the Coinbase full channel in this pass.

### Gaps
- Actual Tardis USD prices were not found (the pricing page 404'd and the FAQ points to the order form).
- Crypto-lake and CoinAPI pricing and depth coverage were not researched.
- The exact bookDepth/bookTicker coverage on data.binance.vision for spot needs a bucket listing check.
