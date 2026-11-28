# Hummingbot as a market-making framework: strategies, simulation, and evidence of profitability

Scope note: source-code facts below were read on 2026-11-28 from the `master` branch through `gh api repos/hummingbot/hummingbot/contents/...` (read-only). File links point to `master`. Tags: [strong] = code or several credible sources; [weak] = a single source or anecdote; [marketing] = a vendor claim with no evidence.

## 1. Maturity and activity

### Takeaway
Hummingbot is a large, actively maintained Apache-2.0 Python/Cython framework. It shipped a minor release about every 1-2 months through 2025-2026. Development is now centred on "Strategy V2" (controllers + executors). The V1 strategies (PMM, Avellaneda, XEMM) remain in the tree as legacy.

### Cited Findings
- As of 2026-11-28: 21,417 stars, 5,176 forks, 210 open issues, last push 2026-11-27, license Apache-2.0 [strong] — `gh api repos/hummingbot/hummingbot` ([repo](https://github.com/hummingbot/hummingbot))
- Releases: v2.5.0 (2025-04-21), v2.6.0/2.6.1 (Jun 2025), v2.7.0 (Jul), v2.8.0 (Aug), v2.9.0 (Sep), v2.10.0 (Nov 2025), v2.11.0 (Dec 2025), v2.12.0 (2026-01-26), v2.13.0 (Mar), v2.14.0 (Apr), v2.15.0 (Jun), v2.16.0 (Jul), v2.17.0 (Sep), v2.18.0 (2026-11-18) [strong] — [releases](https://github.com/hummingbot/hummingbot/releases)
- At least 100 commits since 2026-01-01, and at least 100 in calendar 2025 (the query capped at one page of 100, so true counts are higher) [strong] — `gh api repos/hummingbot/hummingbot/commits?since=...`
- V1 strategy folders still in `hummingbot/strategy/`: `pure_market_making`, `avellaneda_market_making`, `cross_exchange_market_making`, `perpetual_market_making`, `liquidity_mining`, `cross_exchange_mining`, `amm_arb`, `spot_perpetual_arbitrage`, `hedge` [strong] — [strategy dir](https://github.com/hummingbot/hummingbot/tree/master/hummingbot/strategy)
- V2 executors in `hummingbot/strategy_v2/executors/`: `position_executor`, `dca_executor`, `grid_executor`, `order_executor`, `twap_executor`, `xemm_executor`, `arbitrage_executor`, `lp_executor` [strong] — [executors dir](https://github.com/hummingbot/hummingbot/tree/master/hummingbot/strategy_v2/executors)
- Foundation telemetry dashboard: "$108.16B aggregated trade volume reported by 130,456 Hummingbot instances across 399 connectors, tracked since Jan 2025". About 679 instances were active in a 24 h window. The top venues by volume were binance_perpetual, okx, and hyperliquid_perpetual [strong for usage; says nothing about PnL] — [reporting.hummingbot.org](https://reporting.hummingbot.org/), [docs](https://hummingbot.org/reporting/)
- Funding model: exchange partners "share a portion of user-generated fees with the Foundation". Sponsors include XRPL, Hyperliquid, Bitget and Backpack [strong] — [Sponsors](https://hummingbot.org/about/sponsors/)

### Inferences
- The Foundation is paid on volume (fee sharing and sponsors), not on user PnL. Its incentive is volume, which market-making bots generate whether or not they profit. Treat its profitability statements accordingly.
- The volume is dominated by perpetuals venues (binance_perpetual, hyperliquid_perpetual). This suggests much current usage is V2 perps controllers, not spot PMM at the touch.

### Gaps
- I did not compute exact 2025 and 2026 commit counts (pagination was capped). Contributor counts were not pulled.

## 2. Quoting logic and defaults of each MM strategy (from source)

### Takeaway
None of Hummingbot's MM strategies has a short-horizon adverse-selection model. They protect themselves with:
- wider spreads,
- a long post-fill cooldown (`filled_order_delay` = 60 s),
- not requoting when the price change is within a tolerance,
- size skew (PMM) or reservation-price skew (Avellaneda),
- an external or "lead" price source,
- hedging on a second venue (XEMM).

The Avellaneda implementation estimates kappa online by fitting an exponential to trade volume against distance from mid. gamma (risk_factor) and eta are manual inputs.

### Cited Findings — pure_market_making (V1)
- Defaults from the config map [strong] ([pure_market_making_config_map.py](https://github.com/hummingbot/hummingbot/blob/master/hummingbot/strategy/pure_market_making/pure_market_making_config_map.py)):
  - Prompted with no default: `bid_spread`, `ask_spread`, `order_refresh_time`, `order_amount`.
  - Order refresh and age: `minimum_spread = -100` (effectively disabled), `max_order_age = 1800` s, `order_refresh_tolerance_pct = 0`.
  - Price band: `price_ceiling = price_floor = -1` (off), `moving_price_band_enabled = False`, `price_ceiling_pct = 1`, `price_floor_pct = -1`, `price_band_refresh_time = 86400`.
  - Order levels: `ping_pong_enabled = False`, `order_levels = 1`, `order_level_spread = 1` (%).
  - Inventory skew: `inventory_skew_enabled = False`, `inventory_target_base_pct = 50`, `inventory_range_multiplier = 1`.
  - Fill handling: `filled_order_delay = 60` s, `hanging_orders_enabled = False`, `hanging_orders_cancel_pct = 10`.
  - Order optimization: `order_optimization_enabled = False`, bid/ask optimization depth 0.
  - Pricing: `add_transaction_costs = False`, `price_source = current_market`, `price_type = mid_price`, `custom_api_update_interval = 5` s.
- Proposal pipeline in `c_tick`:
  1. Create the base proposal (mid ± spread per level).
  2. Order-level modifiers: price band, then ping-pong.
  3. Price modifiers: order optimization, then add transaction costs.
  4. Size modifiers: inventory skew.
  5. Budget constraint.
  6. Filter out takers.

  [strong] — [pure_market_making.pyx](https://github.com/hummingbot/hummingbot/blob/master/hummingbot/strategy/pure_market_making/pure_market_making.pyx) (lines ~715-930)
- **Inventory skew changes order sizes, not prices.** `c_apply_inventory_skew` multiplies buy sizes by `bid_ratio` and sell sizes by `ask_ratio`. The ratios come from `c_calculate_bid_ask_ratios_from_base_asset_ratio(base, quote, price, target_base_pct, total_order_size * inventory_range_multiplier)`. Prices are untouched [strong] — same file, `c_apply_inventory_skew`
- **Order optimization ("penny jumping")** works as follows [strong] — `c_apply_order_optimization`:
  - It finds the top bid after skipping `bid_order_optimization_depth` plus the bot's own size.
  - It sets the buy one tick above it (`ceil(top_bid/quantum)+1`), but never above the spread-based price (`min(proposal, price_above_bid)`).
  - The ask side mirrors this.
- **Refresh tolerance:** active orders are not cancelled if every proposed price is within `order_refresh_tolerance_pct` of the live price (`abs(proposal-current)/current`). Orders also get cancelled after `max_order_age` [strong] — `c_is_within_tolerance`, `c_cancel_active_orders`, `c_cancel_active_orders_on_max_age_limit`
- **minimum_spread:** any non-hanging order whose distance from the current price drops below `minimum_spread` is cancelled [strong] — `c_cancel_orders_below_min_spread`
- **Ping-pong:** the strategy tracks net filled buys and sells. After a buy fill it drops buy levels from the next proposal (and vice versa), resetting when they balance [strong] — `c_apply_ping_pong`
- **External price source:** `price_source` can be `current_market`, `external_market` (another exchange or pair) or `custom_api`. `price_type` can be mid_price, last_price, best_bid/ask, inventory_cost, etc. [strong] — config map

### Cited Findings — avellaneda_market_making (V1)
- Defaults [strong] ([avellaneda_market_making_config_map_pydantic.py](https://github.com/hummingbot/hummingbot/blob/master/hummingbot/strategy/avellaneda_market_making/avellaneda_market_making_config_map_pydantic.py)):
  - Model parameters: `risk_factor (gamma) = 1`, `order_amount_shape_factor (eta) = 0`, `min_spread = 0` (%), `inventory_target_base_pct = 50`, `add_transaction_costs = False`.
  - Order lifecycle: `order_refresh_time` prompted, `max_order_age = 1800`, `order_refresh_tolerance_pct = 0`, `filled_order_delay = 60`, `order_optimization_enabled = True`.
  - Estimator buffers: `volatility_buffer_size = 200` ticks, `trading_intensity_buffer_size = 200` ticks.
  - Levels and hanging orders: single order level by default (multi-level default `order_levels = 2`, `level_distances = 0`); hanging orders ignored by default (`hanging_orders_cancel_pct = 10` when enabled).
  - Execution timeframe: infinite, from-date-to-date, or daily-between-times.
- Core formulas from `c_calculate_reservation_price_and_optimal_spread` [strong] ([avellaneda_market_making.pyx](https://github.com/hummingbot/hummingbot/blob/master/hummingbot/strategy/avellaneda_market_making/avellaneda_market_making.pyx), lines ~713-767):
  - `q = (base_balance - q_target) / total_inventory_in_base`. Inventory is relative, so portfolio size does not change the skew.
  - `reservation = mid - q * gamma * vol * T_frac`.
  - `optimal_spread = gamma * vol * T_frac + 2 * ln(1 + gamma/kappa) / gamma`.
  - `ask = max(reservation + spread/2, mid + min_spread/2)` and `bid = min(reservation - spread/2, mid - min_spread/2)`, where `min_spread` is a % of mid.
  - In infinite mode `T_frac = 1`. The code comments say the paper's infinite-horizon equations "contain a few mistakes" (units and cancelling terms), so they reuse the finite form with a fixed time fraction.
  - `vol` is used in absolute price units, not variance. The code comment calls the paper's variance term "another mistake".
- **Volatility estimator** (`InstantVolatilityIndicator`): `vol = sqrt(sum(diff(price_buffer)^2) / N)` over the last `sampling_length` (default 200) mid samples, one per tick. It is a tick-to-tick RMS, deliberately not a deviation from the mean [strong] — [instant_volatility.py](https://github.com/hummingbot/hummingbot/blob/master/hummingbot/strategy/__utils__/trailing_indicators/instant_volatility.py)
- **Trading intensity (alpha, kappa) estimator** (`TradingIntensityIndicator`) [strong] — [trading_intensity.pyx](https://github.com/hummingbot/hummingbot/blob/master/hummingbot/strategy/__utils__/trailing_indicators/trading_intensity.pyx):
  1. It listens to public `OrderBookEvent.TradeEvent`.
  2. For each trade it finds the last mid quote before the trade timestamp. It records `price_level = |trade.price - mid|` and the trade amount.
  3. It keeps the last `sampling_length` (default 30, AS passes 200) timestamp buckets.
  4. It sums amount per distinct price_level (not cumulative).
  5. It fits `lambda(d) = alpha * exp(-kappa * d)` with `scipy.optimize.curve_fit(method='dogbox', bounds >= 0)`, warm-started from the previous values. Fit errors are silently ignored.
  - Note: d is in absolute price units, so kappa is per price unit.
- History of the kappa estimator: the first version derived kappa and gamma from user `min_spread` and `max_spread`. The team said this "didn't provide the best approach". The 2021 refactor made gamma manual and estimated kappa from market data, and eta (from the Fushimi-Rojas-Herman Stanford report) became a manual value in [0,1] defaulting to 0 [strong] — [issue #3286](https://github.com/hummingbot/hummingbot/issues/3286), [issue #4584](https://github.com/hummingbot/hummingbot/issues/4584)
- **eta size transform:** with q > 0 (long), buy sizes are multiplied by `exp(-eta*q)`. With q < 0, sell sizes are multiplied by `exp(eta*q)` [strong] — `c_apply_order_amount_eta_transformation`
- Users questioned the implementation:
  - The sigma handling differs from the blog and paper (std vs variance). A commenter said they were "working on aligning" it [weak] — [issue #5677](https://github.com/hummingbot/hummingbot/issues/5677)
  - Another user claimed the spread's inventory term should be ×2. The Foundation replied it "isn't [a] mistake" [weak] — [issue #6059](https://github.com/hummingbot/hummingbot/issues/6059)
  - Another user asked for a reference for the kappa method and how to choose gamma. No answer was found in the thread [weak] — [issue #4951](https://github.com/hummingbot/hummingbot/issues/4951)
  - "Reservation price is frequently slow to update" [weak] — [issue #5169](https://github.com/hummingbot/hummingbot/issues/5169)

### Cited Findings — cross_exchange_market_making (XEMM, V1) and xemm_executor (V2)
- V1 XEMM defaults [strong] ([config map](https://github.com/hummingbot/hummingbot/blob/master/hummingbot/strategy/cross_exchange_market_making/cross_exchange_market_making_config_map_pydantic.py)):
  - Prompted with no default: `min_profitability`, `order_amount`.
  - Order management: `adjust_order_enabled = True`, `cancel_order_threshold = 5.0` (%), `limit_order_min_expiration = 130` s, `top_depth_tolerance = 0`, `anti_hysteresis_duration = 60` s.
  - Sizing: `order_size_taker_volume_factor = 25` (%), `order_size_taker_balance_factor = 99.5`, `order_size_portfolio_ratio_limit = 16.67`.
  - Hedging: `slippage_buffer = 5` (%), conversion rate via oracle.
  - Mechanism: it quotes a maker order on venue A priced off the taker book on venue B, and hedges each maker fill with a taker order on B.
- V2 `xemm_executor` [strong] — [xemm_executor.py](https://github.com/hummingbot/hummingbot/blob/master/hummingbot/strategy_v2/executors/xemm_executor/xemm_executor.py):
  - It prices the maker as `maker_price = taker_vwap_price / (1 ∓ target_profitability ∓ tx_cost_pct)`.
  - It cancels and replaces when `current_profitability - tx_cost < min_profitability` or `> max_profitability`.
  - The hedge is a taker order on the other venue.

### Cited Findings — V2 market-making controllers
- `MarketMakingControllerConfigBase` defaults [strong] ([market_making_controller_base.py](https://github.com/hummingbot/hummingbot/blob/master/hummingbot/strategy_v2/controllers/market_making_controller_base.py)):
  - Market: `connector_name = binance_perpetual`, `trading_pair = WLD-USDT`, `leverage = 20`, `position_mode = HEDGE`.
  - Spreads: `buy_spreads = sell_spreads = "0.01,0.02"` (fractions).
  - Executor lifecycle: `executor_refresh_time = 300` s, `cooldown_time = 15` s.
  - Triple barrier: `stop_loss = 0.03`, `take_profit = 0.02` (exit by LIMIT order), `time_limit = 2700` s, `trailing_stop = None`.
  - Rebalance: `position_rebalance_threshold_pct = 0.05`.
- Price per level = `reference_price * (1 ± spread[level] * spread_multiplier)`. Each level becomes a separate `PositionExecutor` with its own triple barrier. A level is blocked for `cooldown_time` after a stop-loss close [strong] — same file (`get_price_and_amount`, `get_levels_to_execute`)
- `pmm_simple`: reference = mid, multiplier = 1, fixed spreads. Each fill becomes a position managed by triple barrier [strong] — [pmm_simple.py](https://github.com/hummingbot/hummingbot/blob/master/controllers/market_making/pmm_simple.py)
- `pmm_dynamic` [strong] — [pmm_dynamic.py](https://github.com/hummingbot/hummingbot/blob/master/controllers/market_making/pmm_dynamic.py):
  - Candles default to 3m. Spreads are in units of volatility (default `buy/sell_spreads = 1,2,4`), with `spread_multiplier = NATR(14)`.
  - The reference price is shifted by MACD(21,42,9): `close * (1 + (0.5*z(MACD) + 0.5*sign(MACDh)) * NATR/2)`, with the sign chosen to lean against MACD.
- `dman_maker_v2`: each level is a DCA executor in MAKER mode with `dca_spreads = 0.01,0.02,0.04,0.08` and `dca_amounts = 0.1,0.2,0.4,0.8`. It adds optional `top_executor_refresh_time` and `executor_activation_bounds` [strong] — [dman_maker_v2.py](https://github.com/hummingbot/hummingbot/blob/master/controllers/market_making/dman_maker_v2.py)

### Inferences
- The two most relevant ideas for our ~-3 bps 5 s markout:
  - **`filled_order_delay` (60 s default):** stop quoting after a fill. This is a crude but explicit acknowledgment that fills cluster around informed moves.
  - **`order_refresh_tolerance_pct`:** do not cancel and replace on small mid changes. With a 500 ms unconditional requote we likely forfeit queue priority. Hummingbot's own paper engine cannot measure that effect either (see section 3).
- Hummingbot's skew is size-based (PMM) or reservation-price-based (AS), never "pull the side under pressure". No strategy uses order-flow imbalance, microprice, or short-horizon toxicity signals. `pmm_dynamic` signals are 3-minute candles, far too slow to address a 5 s markout.
- The default V2 spreads (1-2 %) and 2 %/3 % barriers on 20x perps show these controllers are wide-spread mean-reversion / directional tools, not tight touch quoting like ours.
- The AS kappa fit uses public trades' distance from mid. It is close to what we could compute from Binance/Coinbase/Kraken trade streams. It needs about 200 ticks to warm up, and fit failures pass silently.

### Gaps
- The `perpetual_market_making` source was not read in detail. It is reported to be PMM plus a position-management layer; not verified here.
- `hanging_orders_tracker.py` internals were not read (beyond the cancel_pct default).

## 3. Paper trading and backtesting fill models

### Takeaway
Hummingbot's paper exchange has no queue model and no latency model for limit orders, but it is more conservative than first-in-queue at the touch:
- A resting limit order fills **only when a public trade prints strictly through its price**, or when the opposite best price crosses it.
- When it does fill, it fills the **full order quantity**, regardless of the trade size.

The V2 backtester is candle-based (1m default) with a flat `trade_cost`. It cannot measure sub-minute adverse selection.

### Cited Findings
- `c_match_trade_to_limit_orders` [strong] — [paper_trade_exchange.pyx](https://github.com/hummingbot/hummingbot/blob/master/hummingbot/connector/exchange/paper_trade/paper_trade_exchange.pyx) (lines ~895-940):
  - A public SELL trade hits maker bids. A bid is processed only if `bid.price > trade_price`; the loop breaks when `price <= trade_price`.
  - Symmetrically, an ask fills only if `ask.price < trade_price`.
  - So a trade at exactly our price does not fill us.
- `c_process_crossed_limit_orders_for_trading_pair`: a resting buy fills when the opposite best ask is `<=` the buy price, and vice versa [strong] — same file (lines ~836-875)
- Fill quantity: `c_process_limit_bid_order` uses `cpp_limit_order_ptr.getQuantity()` (the whole order). No partial fills keyed to trade size were found [strong] — same file (line ~641+)
- Paper limit fills are charged a maker fee via `build_trade_fee(... is_maker=True ...)`. Market orders are queued and executed after `TRADE_EXECUTION_DELAY = 5.0` s, at taker fee [strong] — same file (lines 144, 609-640, 658-695)
- V2 backtest (`BacktestingEngineBase.run_backtesting(..., backtesting_resolution="1m", trade_cost=0.0002)`) [strong] — [backtesting_engine_base.py](https://github.com/hummingbot/hummingbot/blob/master/hummingbot/strategy_v2/backtesting/backtesting_engine_base.py), [position_executor_simulator.py](https://github.com/hummingbot/hummingbot/blob/master/hummingbot/strategy_v2/backtesting/executors_simulator/position_executor_simulator.py):
  - A limit entry is considered filled at the first candle whose `close <= entry_price` (buy).
  - The entry price used is that candle's **close**, not the limit price.
  - PnL comes from close-to-close returns minus `2 * trade_cost`. The stop-loss is hit on the bar's low/high.
  - There is no queue, latency, or order-book simulation.

### Inferences
- Compared with our engine (first-in-queue at the touch), Hummingbot paper is stricter on *whether* a fill happens (trade-through only) but looser on *size* (full fill).
- In Hummingbot paper, the trade-through rule biases fills toward moments when the price moved through us. This captures some adverse selection automatically, so paper PnL is probably less rosy than a touch-fill model.
- Neither Hummingbot tool models cancel/replace latency, so neither can validate refresh-tolerance or queue-priority effects. Live or "shadow" order data is required for that.

### Gaps
- I found no current hummingbot.org page documenting paper-trade fill assumptions. `/global-configs/paper-trade/` returned 404, so the code is the only source.

## 4. Evidence on real profitability (PMM, AS, liquidity mining)

### Takeaway
There is no systematic public evidence that retail Hummingbot PMM or AS is profitable from spread capture alone:
- Positive reports are anecdotal and usually rely on special conditions: zero-fee pairs, illiquid long-tail pairs, or liquidity-mining rewards.
- The Foundation's own materials frame inventory risk as "the main risk" and frame exchange or issuer rewards as the compensation model.
- Its funding comes from exchange fee-sharing, tied to volume.

### Cited Findings
- Hummingbot's founding thesis (liquidity-mining paper): exchanges and issuers "spend an estimated $1.2 billion per year compensating market makers... in the form of rebates, fees, and opportunity cost of lent inventory". Liquidity mining proposes paying a crowd of individual market makers instead. Its simulations show returns correlated with filled volume [marketing/whitepaper, simulation only] — [liquidity-mining.pdf](https://hummingbot.org/liquidity-mining.pdf)
- Launch blog: "Simulations show that users can earn 10-50% annually", with "5-10x cost savings for exchanges" [marketing] — [Introducing Liquidity Mining](https://hummingbot.org/blog/introducing-liquidity-mining-a-marketplace-for-market-makers/)
- Rewards methodology: rewards are higher for orders kept in the book consistently, with tighter spreads and larger sizes. The reward is for uptime and depth, not for PnL [strong] — [Demystifying Liquidity Mining Rewards](https://hummingbot.org/blog/demystifying-liquidity-mining-rewards/)
- Hummingbot Academy: "Inventory risk is the main risk of market making". In a downtrend, a symmetric MM "ends up accumulating" the falling asset [strong, vendor education] — [What is Inventory Risk?](https://hummingbot.org/blog/what-is-inventory-risk/), [Guide to the Avellaneda & Stoikov Strategy](https://hummingbot.org/blog/guide-to-the-avellaneda--stoikov-strategy/)
- Reddit r/Hummingbot (snippets only; Reddit blocked full scraping, so these are [weak]):
  - Thread "Has anyone made any actual money with this?" — [link](https://www.reddit.com/r/Hummingbot/comments/1816ov3/has_anyone_made_any_actual_money_with_this/)
  - "Is Hummingbot Actually Profitable": a reply says that if you expect to just get the bot and make money, "you will fail because it's a framework" — [link](https://www.reddit.com/r/Hummingbot/comments/1ti805d/is_hummingbot_actually_profitable/)
  - "Beginner's Top Misconceptions": campaigns "look like they give off the wildest return... assuming you mine them without losing money" — [link](https://www.reddit.com/r/Hummingbot/comments/t4zmvx/beginners_top_misconceptions/)
  - Positive anecdote (2021): "BUSD-USDT Pure Market Making 60% APY", explicitly exploiting a zero-fee pair at about 0.01% gains per trade — [link](https://www.reddit.com/r/Hummingbot/comments/mw0oc1/busdusdt_pure_market_making_60_apy_tax_reporting/)
  - Positive anecdote (2021): a "17.10%" return at about 10 trades/day on hand-picked pairs — [link](https://www.reddit.com/r/Hummingbot/comments/lmos66/sharing_is_caring_3_trading_pairs_i_picked/)
- Third-party summary: inventory imbalance and adverse selection, "not the software", decide whether a spread strategy works [weak] — [darkbot.io](https://darkbot.io/blog/best-market-making-bots)
- Non-Hummingbot but similar: a small MM bot "captured +$19.21 in spread and still lost money" [weak] — [r/algotrading](https://www.reddit.com/r/algotrading/comments/1xzkpjl/postmortem_my_tiny_marketmaking_bot_captured_1921/)
- No GitHub issues were found for "avellaneda losing" or "adverse selection". The issue tracker is about mechanics, not PnL [strong as absence, for the queries tried] — `gh search issues --repo hummingbot/hummingbot`

### Inferences
- The realistic retail income sources visible in Hummingbot's ecosystem are:
  1. exchange or issuer liquidity rewards (liquidity mining, now largely historical),
  2. zero-fee or rebate pairs,
  3. wide spreads on illiquid long-tail pairs.

  None of these applies to tight touch quoting on BTC/ETH majors at retail fees. That is consistent with our ~-1 to -1.5 bps per fill.
- The positive anecdotes are from 2021 and condition-specific; they do not show a durable edge on majors.

### Gaps
- Full Reddit thread contents could not be retrieved (scraping blocked). Discord and Botcamp materials were not accessible without accounts, which was out of scope.
- I found no Foundation-published aggregate PnL statistics. The reporting dashboard shows volume only.
- I could not verify whether the 2021-era liquidity-mining campaigns (Hummingbot Miner) still run in 2026.

## 5. Ideas worth porting into a Rust bot

### Takeaway
The cheapest ideas to port directly target our adverse-selection and churn problem: a post-fill cooldown, requote tolerance, a lead/external price source, a minimum spread around the true mid, and an online kappa fit. AS reservation pricing and XEMM hedging are larger changes. Hummingbot offers no ready answer to sub-second toxicity.

### Cited Findings (each idea maps to code in sections 2-3)
- `filled_order_delay`: pause new quotes N seconds after any fill (default 60 s) [strong] — PMM and AS config maps
- `order_refresh_tolerance_pct` + `max_order_age`: keep resting orders, and their queue position, unless the price moved by more than X% or the order is older than T [strong] — `c_is_within_tolerance`
- `minimum_spread`: cancel any order closer to the (possibly external) mid than the minimum spread [strong] — `c_cancel_orders_below_min_spread`
- `price_source = external_market`: quote around another venue's mid [strong] — PMM config map
- Ping-pong: after a buy fill, drop the buy side until a sell fills [strong] — `c_apply_ping_pong`
- Inventory-based **size** skew (PMM) and the eta exponential size shrink (AS), as alternatives or complements to price skew [strong]
- Online kappa: fit `alpha*exp(-kappa*d)` on public trade volume vs |trade - prior mid|, over a rolling window of about 200 ticks [strong] — `TradingIntensityIndicator`
- XEMM: quote passively on venue A and hedge each fill on venue B; requote when hedge profitability leaves the [min, max] band [strong] — `xemm_executor.py`
- Backtest design: Hummingbot's trade-through-only fill rule is a stricter paper-fill model than ours. It is also wrong on size (it fills the full order) [strong] — `paper_trade_exchange.pyx`

### Inferences
- Port first, all cheap: (a) a trade-through-only paper-fill option, with partial fill capped at the printed trade size, to check whether our +2 bps edge-at-fill survives; (b) a refresh tolerance instead of an unconditional 500 ms requote; (c) a post-fill cooldown sized to our 5 s markout horizon, not 60 s.
- An external price source is the same idea as our S3-E03 lead-venue fair value, which did not clear our bar in backtest. Hummingbot provides it as a plain option with no evidence it works, so it does not argue for revisiting S3-E03.
- Avellaneda: the online kappa fit gives a market-derived minimum spread, `2*ln(1+gamma/kappa)/gamma`. That could replace our hand-set base spread × regime multiplier. It does not address adverse selection.
- Nothing in Hummingbot addresses toxicity at the 1-5 s horizon (no OFI, microprice, or trade-sign signals). For that we need other sources (academic or HFT-style open-source bots).

### Gaps
- None of these ideas has published, Hummingbot-backed profitability evidence. Their value to us has to be tested in our own backtest or paper runs.
