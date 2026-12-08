# hftbacktest and nautilus_trader as HFT / market-making backtest and trading frameworks

Scope: what the two frameworks model (queue, latency, fees, L2/L3, partial fills), what hftbacktest's MM tutorials actually do and report, live-vs-backtest evidence, maturity, and which ideas port to our Rust paper MM bot (one bid + one ask at the touch on ETH/BTC-USDT, Binance/Coinbase/Kraken, retail fees, 500 ms requote, ~+2 bps edge at fill, ~-3 bps 5 s markout, fills simulated as first in queue).

Labels: [strong] = read in primary source (docs page, source code, or the maintainer's own words); [weak] = secondary, a third-party comment, or my reading of partial material; [marketing] = self-description by the project.

Snapshot date: 2026-11-28.

## hftbacktest: fill, queue, latency, fee and exchange models

### Takeaway
hftbacktest replays L2 market-by-price (and L3 market-by-order) books plus trades tick by tick. It keeps two timestamps for every event (exchange and local), so feed latency comes from the data itself, and order entry and response latencies come from a pluggable model. A new order joins the back of the queue. Book decreases move the estimated queue position forward only with a probability set by a queue function. The maintainer's own advice from live comparison is to make queue fills harder, not easier. All of this is plain, small Rust that ports easily.

### Cited Findings
- **Purpose** [marketing]. The framework is "designed for developing high frequency trading and market making strategies". It "focuses on accounting for both feed and order latencies, as well as the order queue position for order fill simulation". It does full order book reconstruction from L2 market-by-price and L3 market-by-order feeds. — [README](https://github.com/nkaz001/hftbacktest/blob/master/README.rst)
- **No market impact** [strong]. "your order cannot make any changes to the simulated market, no market impact is considered". The docs tell users to test live and adjust the backtest to the live discrepancies. — [Order Fill docs](https://hftbacktest.readthedocs.io/en/latest/order_fill.html)
- **Exchange models** [strong]:
  - `NoPartialFillExchange` (the default) fills a resting buy when one of these holds: price ≥ best ask; price > sell trade price; or the order is at the front of the queue and price == sell trade price.
  - `PartialFillExchange` gives a full fill on a cross or a trade-through. At the front of the queue with an equal trade price, the fill is limited to the remaining trade quantity.
  - The 2023–2025 MM tutorials all use `no_partial_fill_exchange()`.
  - Sources: [Order Fill docs](https://hftbacktest.readthedocs.io/en/latest/order_fill.html), [OBI tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/Market%20Making%20with%20Alpha%20-%20Order%20Book%20Imbalance.html)
- **RiskAdverseQueueModel** [strong]. On a new order, the quantity ahead (`front_q_qty`) is set to the displayed quantity at that price. Trades at the price subtract their size. Book updates only cap the quantity ahead at the new level size (`min(front, new_qty)`), meaning cancels are assumed to come from behind you. The order fills when the quantity ahead goes below zero, and the excess is the fill size (rounded to lot size). The docs call it "the most conservative model". — [queue.rs](https://github.com/nkaz001/hftbacktest/blob/master/hftbacktest/src/backtest/models/queue.rs), [Order Fill docs](https://hftbacktest.readthedocs.io/en/latest/order_fill.html)
- **ProbQueueModel** [strong], from the source:
  - On a book decrease `chg` (net of trade quantity already counted in `cum_trade_qty`), with `front` = quantity ahead and `back = prev_qty - front`, it computes `p = prob(front, back)`.
  - Then `est_front = front - (1-p)*chg + min(back - p*chg, 0)`, capped at `new_qty`.
  - Increases leave the quantity ahead unchanged.
  - Source: [queue.rs](https://github.com/nkaz001/hftbacktest/blob/master/hftbacktest/src/backtest/models/queue.rs)
- **Probability functions in the source** [strong]:
  - `PowerProbQueueFunc(n)`: `p = back^n / (back^n + front^n)`.
  - `LogProbQueueFunc`: `f(x) = log(1+x)`, same ratio form.
  - There are also `LogProbQueueFunc2`, `PowerProbQueueFunc2` and `PowerProbQueueFunc3`.
  - Source: [queue.rs](https://github.com/nkaz001/hftbacktest/blob/master/hftbacktest/src/backtest/models/queue.rs)
- **Probability functions in the tutorial** [strong]. The tutorial gives position-based forms, with x = queue position (1 = front) and V = queue size:
  - Power: `(1-(x-1)/V)^n`
  - Power2: `1-((x-1)/V)^n`
  - Power3: `(1-(x-1)/V)^(1/n)`
  - Log: `1-ln(x)/ln(V)`
  - Log2: `ln(V-x+1)/ln(V)`
  - The docs require that the probability at the head is 0 and at the tail is 1. My note: these differ in form from the `back/(back+front)` code, so check the code before porting. — [Probability Queue Models tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/Probability%20Queue%20Models.html), [Order Fill docs](https://hftbacktest.readthedocs.io/en/latest/order_fill.html)
- **L3** [strong]. There is an `L3QueueModel` trait and an `L3FIFOQueueModel`. "Level 3 Market-By-Order backtesting" is ticked done on the roadmap. There is a "Level-3 Backtesting" example notebook. — [queue.rs](https://github.com/nkaz001/hftbacktest/blob/master/hftbacktest/src/backtest/models/queue.rs), [ROADMAP](https://github.com/nkaz001/hftbacktest/blob/master/ROADMAP.md), [examples dir](https://github.com/nkaz001/hftbacktest/tree/master/examples)
- **Latency model** [strong]:
  - The docs define three latencies:
    - Feed latency: exchange send to local receipt. It comes from the data's exch_ts and local_ts.
    - Order entry latency: local send to the matching engine.
    - Order response latency: matching engine to local receipt, which also delays fill reports.
  - `ConstantLatency::new(entry, response)`.
  - `IntpOrderLatency` linearly interpolates rows of `(req_ts, exch_ts, resp_ts)`. A row with exch_ts ≤ 0 marks an exchange rejection and returns negative latency. It takes a `latency_offset` that adds the offset to exch_ts and twice the offset to resp_ts, to relocate data collected at another site.
  - The docs call IntpOrderLatency "the most accurate among the provided models", and say to collect the data "by submitting unexecutable orders regularly".
  - Sources: [Latency Models docs](https://hftbacktest.readthedocs.io/en/latest/latency_models.html), [latency.rs](https://github.com/nkaz001/hftbacktest/blob/master/hftbacktest/src/backtest/models/latency.rs)
- **Order latency without live data** [strong]. The tutorial generates order latency from feed latency (resampled to about 1 s) with a multiplier and an offset. It warns that order latency "does not need to be proportional to feed latency". It suggests that a regression on feed latency, volume and event count is an option. Not yet supported, per the roadmap: separate latencies for place, modify and cancel. — [Order Latency Data notebook](https://github.com/nkaz001/hftbacktest/blob/master/examples/Order%20Latency%20Data.ipynb), [latency.rs](https://github.com/nkaz001/hftbacktest/blob/master/hftbacktest/src/backtest/models/latency.rs), [ROADMAP](https://github.com/nkaz001/hftbacktest/blob/master/ROADMAP.md)
- **Fee models** [strong]:
  - `TradingValueFeeModel`: fee × notional.
  - `TradingQtyFeeModel`: fee × quantity.
  - `FlatPerTradeFeeModel`.
  - Each takes either `CommonFees(maker, taker)` or `DirectionalFees` (buyer and seller fee added on top).
  - A negative maker fee is a rebate.
  - Source: [fee.rs](https://github.com/nkaz001/hftbacktest/blob/master/hftbacktest/src/backtest/models/fee.rs)
- **Queue model choice from live** [strong]. The maintainer wrote (2023, Backtest VS Live): "it seems that filling orders in the queue is more difficult, so there is a need to apply a more significant penalty for queue fills". He added `LogProbQueueModel2` for this. For a pessimistic fill he suggested "PowerProbQueueModel3 with a higher n value". For Binance Futures he suggested fusing bookTicker (top of book) with L2 depth for finer data. — [Discussion #54](https://github.com/nkaz001/hftbacktest/discussions/54), [Discussion #75](https://github.com/nkaz001/hftbacktest/discussions/75)
- **Accuracy goal** [strong]. The README argues that a backtest should be neither too pessimistic nor too optimistic. If you trade live in a given month, the backtest of that month "should produce results that closely align with the actual results" before any tuning. — [README](https://github.com/nkaz001/hftbacktest/blob/master/README.rst)

### Inferences
- Our "first in queue" paper fill matches none of these models. The fill rule closest to ours is `NoPartialFillExchange` with the queue ahead fixed at zero. hftbacktest's most conservative model (RiskAdverse) instead puts us behind all displayed size at that price, and the maintainer says even the probabilistic models can be too generous.
- The data we already store (L2 plus trades with exchange and local timestamps) is exactly what RiskAdverseQueueModel and ProbQueueModel need. Both are under ~100 lines of Rust.
- The `cum_trade_qty` trick matters for our replay. Without it, a trade that also shows up as a depth decrease gets counted twice and advances the queue twice. That is an easy bug in any home-made queue model.

### Gaps
- I did not read the full numeric comparison in the Probability Queue Models tutorial. The page summary gave formulas but not the PnL differences between models.
- I did not inspect the L3FIFOQueueModel internals or the PartialFillExchange code paths.

## hftbacktest tutorials: strategy logic, parameter fitting, results, fee assumptions

### Takeaway
Every MM tutorial backtests Binance Futures with a **-0.005% maker rebate (-0.5 bps) and a 0.07% taker fee**, and the author states that this is "the highest market maker rebate available on Binance Futures". Typical return per trade is about 0.2–1.4 bps for BTC/ETH-class assets, including that +0.5 bps rebate. So under retail maker fees most of these results would shrink to roughly zero or turn negative. The exception is the large-tick queue strategy. All tutorials use interpolated real or feed-derived order latency, power-probability queue models (n=2 or 3) and no partial fills.

### Cited Findings
- **Common settings in all MM tutorials** [strong]:
  - `trading_value_fee_model(-0.00005, 0.0007)`, i.e. a 0.005% rebate (Binance Futures' best).
  - `intp_order_latency`.
  - `power_prob_queue_model(2.0)` in the 2022–2023 tutorials and `(3)` in the 2024–2025 tutorials.
  - `no_partial_fill_exchange()`.
  - Sources: [GLFT](https://hftbacktest.readthedocs.io/en/latest/tutorials/GLFT%20Market%20Making%20Model%20and%20Grid%20Trading.html), [OBI](https://hftbacktest.readthedocs.io/en/latest/tutorials/Market%20Making%20with%20Alpha%20-%20Order%20Book%20Imbalance.html), [Basis](https://hftbacktest.readthedocs.io/en/latest/tutorials/Market%20Making%20with%20Alpha%20-%20Basis.html), [APT](https://hftbacktest.readthedocs.io/en/latest/tutorials/Market%20Making%20with%20Alpha%20-%20APT.html), [Large tick](https://hftbacktest.readthedocs.io/en/latest/tutorials/Queue-Based%20Market%20Making%20in%20Large%20Tick%20Size%20Assets.html)

### GLFT market making + grid trading [strong]
Source: [GLFT tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/GLFT%20Market%20Making%20Model%20and%20Grid%20Trading.html)

- **Model.** Uses the Guéant–Lehalle–Fernandez-Tapia closed-form approximation:
  - `c1 = 1/(ξΔ)·ln(1+ξΔ/k)`
  - `c2 = sqrt(γ/(2AΔk)·(1+ξΔ/k)^(k/(ξΔ)+1))`
  - `half_spread = c1 + Δ/2·σ·c2`
  - `skew = σ·c2`
  - bid = fair − (half_spread + skew·q); ask = fair + (half_spread − skew·q)
- **Fitting intensity.** Uses λ(δ) = A·exp(−kδ), fitted by linear regression of log λ on δ. Here λ is the trade arrival rate at distance δ ticks from mid, measured from market trades.
  - Example fits: unconstrained A≈0.843, k≈0.0170; restricted to ≤70 ticks, A≈2.986, k≈0.0424.
  - The author simplifies by not considering queue position when measuring intensity: any trade through the level counts as a fill.
- **Volatility.** σ = std of 100 ms mid changes × √10.
- **Update cadence.** A, k and σ are refit every 5 s over a 10 min window. Quotes update every 100 ms.
- **Parameters.** γ=0.05, Δ=1, adj1=1, adj2=0.05 (skew scaled down). grid_num=20, grid_interval = max(round(half_spread_ticks)·tick, tick).
- **Results.** Data is ETHUSDT and LTCUSDT futures, 2022–2023 files.

  | Variant | Sharpe (SR) | Return | Trades/day |
  |---|---|---|---|
  | Raw GLFT, 1 day | −246 | −2.06% | 13.6k |
  | adj2=0.05, 1 day | 1.2 | +0.036% | |
  | 5-day ETH | 16.3 | 3.1% | |
  | 5-day ETH + grid | 19.8 | 5.6% | 5.9k |
  | 5-day LTC + grid | 17.2 | 12.3% | |

- **Author caveats.** Profits come "primarily through rebates" from high volume. Without the adjustment the skew is too strong, and the result is break-even at best even with rebates.
- **Maintainer on GLFT and grids** [strong]: the GLFT here "is derived from a high-frequency grid-trading model that fixes the quoting price within a given grid", so it does not re-place orders every interval. — [Discussion #80](https://github.com/nkaz001/hftbacktest/discussions/80)

### Market making with alpha: order book imbalance [strong]
Source: [OBI tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/Market%20Making%20with%20Alpha%20-%20Order%20Book%20Imbalance.html)

- **Alpha.** The standardized imbalance of summed bid size minus summed ask size within a depth band (2.5% of mid, also tested at 0.1%), z-scored over a 1 h window (10 min in one variant).
- **Quote construction:**
  - fair = mid + c1·alpha
  - reservation = fair − skew·(position/order_qty)
  - 1 level per side (grid_num=1, interval one tick)
- **BTC parameters.** half_spread=80, skew=3.5, c1=160, interval 1 s, order_qty $50k, max position 50× order.
- **ETH parameters.** half_spread=5, skew=0.2, c1=10.
- **Results** (ReturnOverTrade, "RoT", is return divided by number of trades):

  | Asset, period | Sharpe (SR) | Return | Trades/day | RoT |
  |---|---|---|---|---|
  | BTC, May 2023 | 10.8 | 34% | 4.1k | 1.39 bps |
  | ETH, May 2023 | 9.0 | 30% | | 1.18 bps |
  | BTC, Jan–Feb 2025 | 5.4 | 46% | | 0.86 bps |
  | BTC, May–Jul 2025 | 3.0 | 25% | | 0.44 bps |
  | BTC volume-generation variant (half_spread=10, 500 ms) | 14.0 | | 8.4k | 0.21 bps |

- **Edge is decaying.** The 2025 runs show lower Sharpe and lower RoT than the 2023 runs.
- **Author caveats.** "For educational purposes only." The volume-generation variant "may not be profitable or may incur losses" but "can help achieve market maker status". The page stresses how strongly returns depend on the rebate.

### Market making with alpha: basis [strong]
Source: [Basis tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/Market%20Making%20with%20Alpha%20-%20Basis.html)

- **Strategy.** Quotes Binance BTCUSDT futures with fair = last spot + rolling 5 min mean of the futures–spot basis. Spot is BTCUSDT or BTCFDUSD. Data is L1 book ticker, Sep–Oct 2024.
- **Parameters.** half_spread=0.0003 (3 bps of fair), skew=half_spread/20, 100 ms interval, $50k orders, max 20×.
- **Results:**
  - BTCUSDT spot leg: Sharpe 3.3, return 5.2% over 2 months, about 540 trades/day, RoT 0.32 bps.
  - FDUSD spot leg: Sharpe 2.1, RoT 0.31 bps.

### Market making with alpha: APT (lead–lag regression) [strong]
Source: [APT tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/Market%20Making%20with%20Alpha%20-%20APT.html)

- **Model.** Futures return = α + β·spot return, with the residual assumed mean-reverting. The predicted price is fair = (1 + β·spot_ret + α)·futures_past_px, using 100 ms sampling, a 5 min rolling window and a 2.5 min shift.
- **Multi-factor fit.** Regression on BTCUSDT and BTCFDUSD spot gave β = [−0.0117, 1.0164] with R² 0.997 on 26.6M observations.
- **Parameters.** half_spread 3 bps, skew = half_spread/20, grid_num 1 or 5.
- **Results** (RoT 0.36–0.91 bps):

  | Variant | Sharpe (SR) | Return |
  |---|---|---|
  | Sep–Oct 2024 | 3.6 | 2.5% |
  | Jan–Feb 2025, simple 0.5/0.5 betas | 2.3 | |
  | Jan–Feb 2025, MLR betas | 3.1 | 5.7% |

- The tutorial lists possible extra factors: CME, Bybit, ETFs, Coinbase and Kraken spot, ETH, SPX, DXY.

### Queue-based MM in large-tick assets [strong]
Source: [Large-tick tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/Queue-Based%20Market%20Making%20in%20Large%20Tick%20Size%20Assets.html)

- **Asset.** CRVUSDT futures, Jul–Aug 2024. The tick is 0.001, about 38 bps of price, versus about 0.018 bps for BTCUSDT.
- **Fair price.** Book pressure = (bid·ask_qty + ask·bid_qty)/(bid_qty + ask_qty). Some variants add a "trade impulse" adjustment.
- **Parameters.** half_spread = 0.49 tick, grid 10 levels at 1 tick, power_prob_queue_model(3).
- **Pure queue variant.** Back off one tick when the best bid size is below 250k and inventory skew already favours selling (and the mirror rule on the ask side).
- **Results:**
  - Book pressure: Sharpe 16.4, return 285%, about 107 trades/day, RoT 15.2 bps.
  - Pure queue: Sharpe 13.2, about 1,840 trades/day, RoT 1.25 bps.
- **Author's explanation.** Profitability is plausibly due to "limited price movement due to the large tick size". This "highlights the importance of queue position modeling in fill simulations for assets with large tick sizes".

### Impact of order latency [strong]
Source: [Impact of Order Latency](https://hftbacktest.readthedocs.io/en/latest/tutorials/Impact%20of%20Order%20Latency.html)

Same GLFT grid strategy and same rebate, run under three latency assumptions:

| Order latency assumption | Sharpe (SR) | Return | RoT |
|---|---|---|---|
| Derived from feed latency | −0.20 | −0.10% | ≈ −0.006 bps |
| Live measured | +1.54 | +0.78% | ≈ +0.05 bps |
| Amplified feed latency (entry 4×, response 3×) | −0.38 | −0.22% | |

The sign of the result flips with the latency assumption.

### Making multiple markets [strong]
Sources: [Intro](https://hftbacktest.readthedocs.io/en/latest/tutorials/Making%20Multiple%20Markets%20-%20Introduction.html), [Main](https://hftbacktest.readthedocs.io/en/latest/tutorials/Making%20Multiple%20Markets.html)

- **Intro.** Shows on synthetic data that 1,000 uncorrelated strategies with Sharpe 0.27 each combine to a portfolio Sharpe of 6.88, and that correlation erodes the benefit.
- **Main.** Runs GLFT grid on many altcoins (no BTC or ETH), per-asset fitted A, k and σ, with ξ>0 and with ξ=0.
- **Author caveats:**
  - Some assets fail because order arrivals are not Poisson. Assets are filtered by Sharpe (cut at −0.5σ).
  - Higher γ gives more skew, a straighter equity curve, worse drawdowns in fast markets and lower profit.
  - Real historical order latency degrades results further than amplified feed latency does.
- The page summary cited an SR of about 3.51 for 40 assets [weak]: I could not confirm whether it is daily or annualized.

### Inferences
- **The rebate is the main ingredient.** Every tutorial earns +0.5 bps per fill from the rebate. Reported RoT for BTC/ETH strategies is 0.2–1.4 bps all-in. Replace the rebate with a retail maker fee F bps and RoT drops by (0.5 + F) bps. Most of the BTC/ETH results go to zero or negative even at F ≈ 1 bps. Our venues' retail maker fees are likely higher than 1 bps [weak: I did not verify our exact fee tiers in this session].
- **The one result that may survive retail fees** is the large-tick CRV queue strategy (15 bps per trade). It relies on a tick that is wide relative to volatility. BTC and ETH on our venues are small-tick markets, so it does not transfer.
- **Our numbers line up with the decay seen in the tutorials.** Our ~+2 bps edge at fill against a ~−3 bps 5 s markout fits the hftbacktest picture. Without an alpha term in the fair price (OBI, basis or lead-venue) and a rebate, quoting at the touch on small-tick BTC/ETH is negative after adverse selection. The OBI tutorial's falling Sharpe and RoT from 2023 to 2025 point the same way.
- **λ(δ)=A·exp(−kδ) can be fitted from our stored trades.** Count trades that print at or through each δ from mid, per time bucket, then regress log λ on δ. The author ignores queue position in this fit, so it overstates fill intensity at the touch.

### Gaps
- I did not open these notebooks: High-Frequency Grid Trading, its "Simplified from GLFT" and "Comparison Across Other Exchanges" variants, Pricing Framework, Fusing Depth Data, Level-3 Backtesting.
- I did not verify the exact aggregate Sharpe in Making Multiple Markets.
- No tutorial reports results under a non-rebate (retail) fee tier. I found no page from the author that quantifies retail-fee profitability.

## hftbacktest live connectors and live-vs-backtest evidence

### Takeaway
Live trading is Rust-only. The README lists Binance Futures and Bybit. The repo also has Binance spot connector code and Hyperliquid and MEXC example scripts. Bots connect to connectors over iceoryx2 IPC. The maintainer frames it as a prototyping path, not a plug-and-play bot. His live-vs-backtest guidance is: model latencies accurately, penalize queue fills more, and compare position-over-time paths. Activity slowed after December 2025.

### Cited Findings
- **Live is Rust-only** [strong]. "Deployment of a live trading bot for quick prototyping and testing using the same algorithm code: currently for Binance Futures and Bybit." Python live is still unchecked on the roadmap. — [README](https://github.com/nkaz001/hftbacktest/blob/master/README.rst), [ROADMAP](https://github.com/nkaz001/hftbacktest/blob/master/ROADMAP.md)
- **Connector code** [strong]:
  - `connector/src` has `binancefutures`, `binancespot` and `bybit`.
  - Orders on Binance Futures go over REST; the WebSocket order API is still a todo.
  - OKX, Hyperliquid, Coinbase and Kraken connectors are unchecked on the roadmap. Hyperliquid and MEXC example scripts and folders exist under `examples/`.
  - External connectors talk to bots over iceoryx2 IPC.
  - Sources: [connector/src](https://github.com/nkaz001/hftbacktest/tree/master/connector/src), [examples](https://github.com/nkaz001/hftbacktest/tree/master/examples), [ROADMAP](https://github.com/nkaz001/hftbacktest/blob/master/ROADMAP.md)
- **Not plug-and-play** [strong]. The maintainer wrote: "hftbacktest is primarily a high-frequency-trading backtesting tool that facilitates a smooth transition to live trading; it is not a plug-and-play trading bot". He said the live part was "in the early stages of development and has not yet been comprehensively tested". That was in 2024. — [Discussion #76](https://github.com/nkaz001/hftbacktest/discussions/76)
- **Backtest VS Live (2023)** [strong]. A user reported a high backtest Sharpe but live losses and "too much fills compared to backtest", using a square probability queue model with `PartialFillExchange`. The maintainer replied:
  - The example "heavily depends on rebates".
  - Compare live and backtest with accurate feed and order latencies.
  - Penalize queue fills more (`LogProbQueueModel2`).
  - Make sure "the position changes over time are almost the same", and plot live position against backtest position.
  - Markets had become more volatile and higher-volume, which needs parameter changes.
  - Source: [Discussion #54](https://github.com/nkaz001/hftbacktest/discussions/54)
- **Calibration check (2026, third party)** [weak]. A non-maintainer comment proposes:
  - Replay the *live order log* as a fixed schedule through the backtester.
  - Compare fills order by order (both / neither / live-only / backtest-only) with McNemar's test, split by queue position at entry.
  - Compare post-fill markout curves at 100 ms, 1 s and 10 s, live against backtest, because "a queue model can produce the right number of fills and still pick the wrong ones".
  - Fit on one week and test on the next.
  - Source: [Discussion #332](https://github.com/nkaz001/hftbacktest/discussions/332)
- **Maturity** [strong]:
  - About 5.1k stars, about 980 forks, 24 open issues, MIT licence.
  - Last push 2025-12-23. Latest release rust-v0.9.4 on 2025-12-10; v0.9.3 Sep 2025, v0.9.2 Aug 2025.
  - The latest commits (Dec 2025) are order-status and submit fixes. Nothing pushed in about 11 months as of 2026-11-28.
  - Source: `gh api repos/nkaz001/hftbacktest` and its `/releases` and `/commits` (run 2026-11-28)

### Inferences
- For us the reusable part is the backtest models, not the live stack. The live stack does not cover Coinbase or Kraken, is REST for Binance orders, and is effectively single-maintainer and dormant since December 2025.
- The markout-comparison check is directly applicable. We already measure 5 s markout live. We should compute the same markout on backtest fills: if backtest markout beats live, the fill model is too generous. Our "first in queue" rule almost certainly fails this test.

### Gaps
- I found no maintainer statement giving real live PnL figures, or confirming that any tutorial strategy is profitable live under retail fees.
- I did not review open issues on connector reliability in depth.

## nautilus_trader: fill model, queue position, data levels, latency, fees, MM examples, adapters, maturity

### Takeaway
nautilus_trader is a large, very active, Rust-core and Python-API event-driven platform. It is mid-migration to a v2 Rust + PyO3 runtime (2.0.0rc9 as of Nov 2026). Its backtest matching engine supports L1/L2/L3 books, and has optional trade-driven execution, liquidity consumption and an explicit `queue_position=True` tracker. That tracker is a conservative, trade-only queue: cancels never advance you. Fill models are mostly probabilistic or synthetic-book shapes. The latency model is static or custom per command type, and feed latency must be approximated. The MM examples are simple teaching strategies with no claimed edge.

### Cited Findings
- **Positioning** [marketing]. "open-source, production-grade, Rust-native engine for multi-asset…". It claims research-to-live parity "without reimplementation". — [README](https://github.com/nautechsystems/nautilus_trader/blob/develop/README.md)
- **Maturity** [strong]:
  - About 31.9k stars, about 4.4k forks, 122 open issues, LGPL-3.0. Pushed 2026-11-28.
  - Latest release tags: v2.0.0rc9 (2026-11-10), rc8 (2026-10-29), rc7 (2026-10-15). Latest stable 1.x: v1.231.0 "Beta" (2026-08-02), announced as the final release with the legacy Cython v1 core.
  - `develop` is now v2-only, and new features target v2. Breaking changes are therefore likely.
  - Sources: `gh api repos/nautechsystems/nautilus_trader` and `/releases` (run 2026-11-28); [v1.231.0 release notes](https://github.com/nautechsystems/nautilus_trader/releases/tag/v1.231.0)
- **Rust workspace** [strong]. Crates include adapters, analysis, backtest, core, data, execution, indicators, live, model, network, persistence, portfolio, pyo3, risk, trading and others. — [crates/](https://github.com/nautechsystems/nautilus_trader/tree/develop/crates)
- **Book types** [strong]. `L1_MBP` (the default; top level only), `L2_MBP` and `L3_MBO`. With L1, order book deltas are ignored by the matching engine. With L2/L3, quotes and bars do not update the book. Bars "cannot establish intrabar price order, spread, depth, or queue position". — [data-and-venues.md](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/concepts/backtesting/data-and-venues.md)
- **FillModel** [strong]:
  - `prob_fill_on_limit` (default 1.0): the probability that a limit order fills when the market touches but does not cross its price.
  - `prob_slippage` (default 0.0): a one-tick adverse move per fill, L1 only. It does not apply to L2/L3 books, and a limit order filled at its limit never slips.
  - Built-in variants: `DefaultFillModel`, `BestPriceFillModel`, `OneTickSlippageFillModel`, `ProbabilisticFillModel`, `TwoTierFillModel`, `ThreeTierFillModel`, `LimitOrderPartialFillModel`, `SizeAwareFillModel`, `CompetitionAwareFillModel` (exposes a `liquidity_factor` share of 1,000 units at best; default 0.3), `VolumeSensitiveFillModel`, `MarketHoursFillModel`.
  - Custom models can return a synthetic order book to fill against.
  - Source: [fill-models.md](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/concepts/backtesting/fill-models.md)
- **Liquidity consumption** [strong]. Historical book data is immutable after a fill. With `liquidity_consumption=False`, the same displayed size can fill several simulated orders. Setting it `True` tracks consumed size per level. "Consumption tracking estimates available size, not order priority." — [fill-prices-and-matching.md](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/concepts/backtesting/fill-prices-and-matching.md), [fill-models.md](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/concepts/backtesting/fill-models.md)
- **Queue position** [strong]. `queue_position=True` together with `trade_execution=True` works as follows:
  - On acceptance, a LIMIT order snapshots the same-side displayed size at its price.
  - Opposite-aggressor trades at that price reduce the quantity ahead.
  - The order becomes fill-eligible at zero, and only trade volume beyond the cleared queue fills on that tick.
  - L2 book changes: a DELETE clears the level and the queue; an UPDATE caps the quantity ahead at the new size; snapshots rebase. Added liquidity never moves you back.
  - L3: a per-order DELETE ahead advances you by that order's size, and size decreases advance by the difference.
  - L1: there are specific rules for quote moves.
  - Limitations: LIMIT orders only; hidden orders and venue-specific priority rules are not modelled. `NO_AGGRESSOR` trades reduce queues on both sides, which is "optimistic".
  - Source: [trade-execution.md](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/concepts/backtesting/trade-execution.md)
- **Modify priority** [strong]. `OrderPriorityResetPolicy` has three settings:
  - `PRICE_CHANGE` (default).
  - `PRICE_OR_QUANTITY_INCREASE`, which matches Kraken spot amend rules.
  - `ANY_MODIFY`, which matches the Binance USD-M modify queue reset.
  - Source: [trade-execution.md](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/concepts/backtesting/trade-execution.md)
- **Paper sandbox** [strong]. The same matching flags (`book_type`, `trade_execution`, `queue_position`, `liquidity_consumption`, `fee_model`, `latency_model`) are available in `SandboxExecutionClientConfig`, which paper-trades against live venue data. — [trade-execution.md](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/concepts/backtesting/trade-execution.md), [execution-flow.md](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/concepts/backtesting/execution-flow.md)
- **Latency** [strong]:
  - `StaticLatencyModel(base_latency_nanos=…)`, plus Python `LatencyModel` subclasses with separate `get_insert_latency`, `get_update_latency` and `get_delete_latency`.
  - Commands wait in an inflight queue until a settlement point.
  - There is no built-in market-data latency. You either set `ts_init` to receipt time, which delays the exchange book too, or replay at event time and add the feed delay to commands. The docs explain when that approximation breaks.
  - Sources: [behavioral_models.md](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/concepts/behavioral_models.md), [execution-flow.md](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/concepts/backtesting/execution-flow.md)
- **Fees** [strong]. `MakerTakerFeeModel(maker_rate, taker_rate)`, `FixedFeeModel`, `PerContractFeeModel`, plus option and probability-priced fee models. Custom Python fee models are allowed. — [behavioral_models.md](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/concepts/behavioral_models.md)
- **MM example strategies (v2, Rust, `crates/trading/src/examples/strategies`)** [strong]:
  - `grid_mm`: a geometric grid around mid, `skew = skew_factor × net_position` shifting the whole grid, `requote_threshold_bps` (default 5) to cut cancel/replace churn, a worst-case exposure check against `max_position`, optional GTD expiry.
  - `composite_market_maker`: one bid and one ask around mid, with inventory skew plus *signal skew* from an external, usually synthetic, instrument (`residual = (signal_mid − baseline)/baseline`). It requotes only when the anchor or the signal impact moves ≥ `requote_threshold_bps`. Orders are post-only.
  - `orderbook_imbalance`: not a market maker. It takes liquidity (FOK/IOC) when the best size ratio is below 0.20, and is described as "a teaching example and has no demonstrated trading edge".
  - Sources: [grid_mm README](https://github.com/nautechsystems/nautilus_trader/blob/develop/crates/trading/src/examples/strategies/grid_mm/README.md), [composite_market_maker README](https://github.com/nautechsystems/nautilus_trader/blob/develop/crates/trading/src/examples/strategies/composite_market_maker/README.md), [orderbook_imbalance README](https://github.com/nautechsystems/nautilus_trader/blob/develop/crates/trading/src/examples/strategies/orderbook_imbalance/README.md)
- **VolatilityMarketMaker (v1 Python)** [strong]. Quotes bid = best_bid − ATR×atr_multiple and ask = best_ask + ATR×atr_multiple, with ATR computed on bars. It is still on the `develop_v1` branch but absent from the v2 tree. — [volatility_market_maker.py @ develop_v1](https://github.com/nautechsystems/nautilus_trader/blob/develop_v1/nautilus_trader/examples/strategies/volatility_market_maker.py)
- **MM tutorials** [strong]. These include `grid_market_maker_dydx.md` and `lighter_rwa_composite_mm.md`, plus order book backtest tutorials for Binance and Bybit and `hurst_vpin_kraken.md`. I did not read them for results. — [docs/tutorials](https://github.com/nautechsystems/nautilus_trader/tree/develop/docs/tutorials)
- **Adapters** [strong]:
  - Rated "stable": AX, Betfair, Binance, Blockchain, Bybit, Coinbase, Databento, Deribit, Derive, dYdX, Hyperliquid, Interactive Brokers, Kraken, Lighter (including Lighter on Robinhood), OKX, Polymarket, Tardis.
  - Rated "beta": CoinAPI, FinFeed, Kalshi.
  - Rust adapter crates exist for all of these, plus a sandbox crate.
  - Sources: [integrations index](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/integrations/index.md), [crates/adapters](https://github.com/nautechsystems/nautilus_trader/tree/develop/crates/adapters)

### Inferences
- Nautilus's queue tracker behaves like hftbacktest's RiskAdverseQueueModel: trades advance the queue, cancels do not (except L3 per-order deletes). That makes two independent frameworks that treat "behind all displayed size, advanced only by trades" as the sane default. Our "first in queue" rule is far more optimistic than either.
- Nautilus covers all three of our venues (Binance, Coinbase, Kraken, all "stable") and has a paper sandbox with queue tracking against live data. Using it as an external cross-check on our fill rate is plausible. Adopting it would mean a large Python/Rust framework dependency in the middle of the v1→v2 cutover.
- `composite_market_maker`'s signal skew from another instrument is the same idea as our S3-E03 lead-venue fair value. The requote-threshold gate is an alternative to our fixed 500 ms requote that reduces queue-priority loss.

### Gaps
- I did not find nautilus-specific maintainer statements on live-vs-backtest MM divergence or real MM profitability.
- I did not read the dYdX grid or Lighter composite MM tutorial results.
- I did not verify per-adapter feature depth, e.g. whether the Coinbase and Kraken adapters provide L2 deltas with exchange timestamps.

## Which ideas port best to our Rust bot

### Takeaway
Highest value, lowest effort:
1. Replace "first in queue" with a RiskAdverse (trade-only) queue estimate in our replay and paper engine, with an optional ProbQueue variant.
2. Add entry and response latency to the replay, preferably measured live with far-from-touch orders.
3. Validate the fill model with order-by-order and markout comparison against live.
4. Treat fees honestly. The hftbacktest results depend on the rebate, and none of them shows retail-fee touch-quoting on BTC/ETH as profitable.

Strategy ideas worth testing after the simulator is honest:
- an alpha term in fair value (OBI, cross-venue basis or APT regression);
- a GLFT-style spread and skew fitted from λ(δ)=A·e^(−kδ);
- requote-threshold gating instead of a fixed 500 ms cancel/replace.

### Cited Findings
- **Queue model to port** [strong]. RiskAdverse and Prob queue logic are a few dozen lines: `front_q_qty` snapshot on entry, minus trades, a cap on depth decreases, and the probabilistic split `est_front = front − (1−p)·chg + min(back − p·chg, 0)` with the `cum_trade_qty` de-duplication. — [queue.rs](https://github.com/nkaz001/hftbacktest/blob/master/hftbacktest/src/backtest/models/queue.rs)
- **Equivalent semantics** [strong]. Nautilus's lifecycle (snapshot, trades reduce, eligible at zero, only excess volume fills, DELETE or UPDATE caps, modify resets priority by venue policy) is the same approach. — [trade-execution.md](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/concepts/backtesting/trade-execution.md)
- **Penalize queue fills** [strong]. The maintainer recommends a bigger penalty for queue fills based on live observation. — [Discussion #54](https://github.com/nkaz001/hftbacktest/discussions/54)
- **Latency data** [strong]. Collect it by periodically submitting unexecutable orders and recording `(req_ts, exch_ts, resp_ts)`, then interpolate. — [Latency Models docs](https://hftbacktest.readthedocs.io/en/latest/latency_models.html), [latency.rs](https://github.com/nkaz001/hftbacktest/blob/master/hftbacktest/src/backtest/models/latency.rs)
- **Latency flips results** [strong]. The latency assumption flipped GLFT from Sharpe −0.20 to +1.54. — [Impact of Order Latency](https://hftbacktest.readthedocs.io/en/latest/tutorials/Impact%20of%20Order%20Latency.html)
- **Venue modify priority** [strong]. Binance USD-M resets queue priority on modify; Kraken spot resets on a quantity increase. — [trade-execution.md](https://github.com/nautechsystems/nautilus_trader/blob/develop/docs/concepts/backtesting/trade-execution.md)
- **Markout validation** [weak]. Replay the live order log as a fixed schedule, compare discordant fills with McNemar's test, and compare live and backtest markouts at 100 ms, 1 s and 10 s. — [Discussion #332](https://github.com/nkaz001/hftbacktest/discussions/332)
- **λ(δ) fitting recipe** [strong]. Log-linear regression of trade arrival intensity against distance from mid, refit every 5 s on a 10 min window. — [GLFT tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/GLFT%20Market%20Making%20Model%20and%20Grid%20Trading.html)
- **Alpha-in-fair-price recipes** [strong]:
  - OBI: z-scored depth imbalance, fair = mid + c1·alpha.
  - Basis: fair = spot + rolling-mean basis.
  - APT: fair = (1 + β·leader_ret + α)·px.
  - Sources: [OBI](https://hftbacktest.readthedocs.io/en/latest/tutorials/Market%20Making%20with%20Alpha%20-%20Order%20Book%20Imbalance.html), [Basis](https://hftbacktest.readthedocs.io/en/latest/tutorials/Market%20Making%20with%20Alpha%20-%20Basis.html), [APT](https://hftbacktest.readthedocs.io/en/latest/tutorials/Market%20Making%20with%20Alpha%20-%20APT.html)
- **Requote gating** [strong]. Requote only when mid or signal impact moves ≥ N bps. — [composite_market_maker README](https://github.com/nautechsystems/nautilus_trader/blob/develop/crates/trading/src/examples/strategies/composite_market_maker/README.md), [grid_mm README](https://github.com/nautechsystems/nautilus_trader/blob/develop/crates/trading/src/examples/strategies/grid_mm/README.md)

### Inferences
- **Order of work for our bot:**
  1. Queue model (RiskAdverse by default; Prob with n=3 as the optimistic bound) in `bot_core`'s paper fills and in the TimescaleDB replay.
  2. Entry and response latency from measured far-from-touch probes, plus feed latency from stored exchange vs local timestamps.
  3. Recompute edge-at-fill and 5 s markout under the new fill model. The expectation is fewer fills and worse markout than now. That is the honest baseline.
  4. Only then retune spread and skew, or add alpha.
- **Do not port the tutorial parameters.** Values like half_spread=80, skew=3.5 and γ=0.05 are fitted to Binance Futures with a −0.5 bps rebate and multi-$M position limits. Our retail maker fee turns their +0.2–1.4 bps per trade into a loss.
- **The tutorial evidence points to a wider spread at our fee tier.** For BTC/ETH at retail fees, the strategy most likely to have positive expectancy is to quote *wider than the touch* (GLFT-style δ from fitted A and k) with a strong alpha or lead-venue fair value. Quoting at the touch loses to fees plus adverse selection, consistent with our measured −1 to −1.5 bps per fill.
- **Neither framework is worth adopting wholesale.** hftbacktest's live stack is dormant and lacks Coinbase and Kraken. Nautilus is heavy and mid-migration. Porting the models (queue, latency, fee with rebate sign) into our own Rust replay is low-risk and keeps our stack.

### Gaps
- I did not confirm our venues' actual current maker fee tiers in this session, so the size of the fee gap versus the −0.5 bps rebate is approximate.
- I found no public benchmark of hftbacktest-vs-live fill-rate accuracy with real numbers. The only evidence is anecdotal (Discussions #54 and #332).
