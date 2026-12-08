# MM talks and podcasts: open-source MM/HFT tooling and DEX / new-venue market making

Scope: talks, livestreams, podcasts, and the write-ups/docs that back them up, judged against a small operator (Rust paper MM, one bid + one ask at the touch on ETH/BTC-USDT at Binance/Coinbase/Kraken, retail fees, tens of ms latency, $10k-$100k, about -1 to -1.5 bps per fill: +2 bps edge at fill, -3 bps 5 s markout, backtester assumes first in queue).
Source-quality tags: [strong] = primary docs/paper/practitioner with specifics; [weak] = summary or secondary; [marketing] = promotional or unverifiable P&L.
Limitation: I could not watch the videos. Talk content comes from video descriptions and chapters, podcast summaries (Podwise) and the docs or blog posts the talks are built on.

## Hummingbot: strategies, defaults, reported results, liquidity-mining economics

### Takeaway
Hummingbot's MM material (Avellaneda-Stoikov blog and demo, Fede Cardoso's V2 controller livestreams, PMM Simple V2 tutorial) is about mechanics and tooling, not verified profitability. Its one headline result (V2 "50%+ in 3 days" at a Bot Battle) is marketing with no capital or risk numbers. Its liquidity-mining economics showed that a small maker's return came from paid rewards per minute of quoted size, not from spread capture. The "10-50% APR" figures came from simulations that left out fill P&L.

### Cited Findings
- **"Guide to the Avellaneda & Stoikov Strategy"**, Hummingbot Foundation blog. Introduced with release 0.38; the exact date is not on the page. It adds `avellaneda_market_making`, a single-pair MM strategy based on the classic A-S paper. [strong for what the strategy is] — [Hummingbot blog](https://hummingbot.org/blog/guide-to-the-avellaneda--stoikov-strategy/); [strategy docs](https://hummingbot.org/strategies/v1-strategies/avellaneda-market-making/)
- **"Technical Deep Dive into the Avellaneda & Stoikov Strategy"**, Hummingbot Foundation (date not shown). Hummingbot does not estimate gamma from data. It backs gamma out of user-set `min_spread`/`max_spread`, current inventory q, volatility sigma and an `inventory_risk_aversion` (IRA) coefficient in [0,1]: gamma = (MaxSpread - MinSpread) / (2|q| sigma^2) * IRA. Kappa (order-book depth/liquidity) is chosen so the strategy starts at the maximum spread at t=0. Eta (order-amount shape factor) = IRA / total base inventory. The post says IRA -> 0 turns A-S into plain pure market making, and that the original model's assumptions do not fit a crypto trader well, which is why they added volatility thresholds and finite closing times. No results or default values are on the page. [strong on mechanics] — [Hummingbot blog](https://hummingbot.org/blog/technical-deep-dive-into-the-avellaneda--stoikov-strategy/)
- **"New Avellaneda Market Making Strategy Demo + AMA | Hummingbot Live"** (YouTube). The chapters include "Strategy Results after 3 Hours" (about 42:44) and a "Prices & Spreads Chart". A 3-hour live demo says nothing statistically about edge. [weak/marketing] — [YouTube](https://www.youtube.com/watch?v=ZbkkGvB-fis)
- **"Hummingbot Live: Understanding Market Making Controller" Parts 1 and 2**, Federico (Fede) Cardoso, Hummingbot CTO. Livestreams on the V2 market-making controllers. Only the descriptions were available, so I have no parameter values. [weak, description only] — [Part 1](https://www.youtube.com/watch?v=qxPdDMWZrss); [Part 2](https://www.youtube.com/watch?v=M8H0GtWASkQ); [Controllers docs](https://hummingbot.org/strategies/v2-strategies/controllers/)
- **"Introducing V2 Strategies"**, Hummingbot Foundation blog. V2 is built from Controllers (the strategy logic, which manages Executors) and Executors (which manage orders and positions on their own), and it is designed to be composable, real-time and backtestable. It claims Fede ran a V2 MM strategy on 3 Binance Futures markets in a Bot Battle and made "50%+" in 3 days with positive P&L in each market. No capital, leverage, pair or drawdown is given, and an educational-only disclaimer is attached. [marketing] — [Hummingbot blog](https://hummingbot.org/blog/introducing-v2-strategies/)
- **"Dashboard Tutorial: PMM Simple V2"**. A walkthrough of setting spreads, backtesting and fine-tuning order spreads in the Hummingbot Dashboard. [weak] — [Hummingbot blog](https://hummingbot.org/blog/dashboard-tutorial-pmm-simple-v2/)
- **Liquidity mining (Hummingbot Miner, run by CoinAlpha)**:
  - The reward is per order-book snapshot, taken once a minute. It is pro-rata to order size, scaled by a spread factor, and only counts spreads inside a cap. In the example, s_max = 1%, a 0.10% spread scores 0.82 and a 0.45% spread scores 0.41. The example campaign paid 0.00046 ETH per minute-snapshot. [strong on mechanics] — [Demystifying Liquidity Mining Rewards](https://hummingbot.org/blog/demystifying-liquidity-mining-rewards/)
  - The whitepaper simulation assumed under $5,000 per month of budget per campaign and $4,000 of capital per maker ($2,000 per side). It says outright that P&L from filled orders was not counted. It produced "10-50% annually". Returns rose with lower competition (lower-liquidity regimes) and correlated with filled volume. [strong source, but the result is simulated, not realized] — [Liquidity Mining whitepaper PDF](https://hummingbot.org/liquidity-mining.pdf); [Introducing Liquidity Mining](https://hummingbot.org/blog/introducing-liquidity-mining-a-marketplace-for-market-makers/)
  - Context from the same post: traditional MM contracts pay a monthly fee for spread, volume and uptime obligations (for example $5,000 per month, about $0.11 per minute). Over 80% of tokens on Binance had at least 0.5% slippage for a $10k order, so the rewarded markets were illiquid long-tail tokens, not BTC/ETH majors. — [Hummingbot blog](https://hummingbot.org/blog/introducing-liquidity-mining-a-marketplace-for-market-makers/)
  - There is also a YouTube playlist, "Liquidity Mining with Hummingbot Miner". — [YouTube playlist](https://www.youtube.com/playlist?list=PLDwlNkL_4MMcocIaFMsnddm-T7nFV_zZM)
- An academic agent comparison (arXiv 2204.13265) reports Hummingbot's agent "stays positive regardless of period" while other agents lost in a highly volatile bull market. This is a simulation paper, not live trading. [weak] — [arXiv 2204.13265](https://arxiv.org/pdf/2204.13265)

### Inferences
- Hummingbot's A-S is a spread-band heuristic dressed in A-S notation: gamma and kappa come from user min/max spreads, not from fitted fill intensity. Adopting "Hummingbot-style A-S" would give the operator inventory skew and volatility-scaled width. It would not supply the missing ingredient, which is a better fair value or a short-horizon alpha to cut the -3 bps 5 s markout.
- The liquidity-mining model shows the economics: on CEX majors with retail fees, small-maker P&L needed an outside subsidy (rewards per minute of resting size in long-tail pairs). Spread capture alone was not modeled as profitable.

### Gaps
- No transcript of the community calls or Botcamp sessions could be retrieved. I found no default parameter values (for example `bid_spread`, `order_refresh_time`, IRA defaults) stated in a talk.
- I found no audited or independent live P&L from Hummingbot users on BTC/ETH majors.
- The current state of Hummingbot's bounty and liquidity-mining programs as of 2026 was not verified.

## hftbacktest (nkaz001): what it models, tutorials, results and lessons

### Takeaway
hftbacktest is the most relevant open-source reference for this operator's backtester gap. It models queue position (probability-based models), feed and order latency (from recorded live latency), L2/L3 book reconstruction, and a maker/taker fee model. Its MM tutorials (GLFT, grid, order-book-imbalance alpha) all assume a -0.5 bps maker rebate (top Binance Futures tier) and 7 bps taker fee. The GLFT tutorial says plainly that its profits come from rebates, so a retail-fee operator should not expect those results to carry over.

### Cited Findings
- **README.** A tick-by-tick backtester and live bot (live support for Binance Futures and Bybit). It does queue-position-aware fill simulation (provided or custom models), feed and order latency modeling (provided or custom), and full book reconstruction from L2 Market-By-Price and L3 Market-By-Order. Its stated philosophy is that edges are small, so a backtest should be neither too pessimistic nor too optimistic, and you should know how and by how much it differs from live. [strong] — [GitHub nkaz001/hftbacktest](https://github.com/nkaz001/hftbacktest)
- **Tutorial list**: Data Preparation; Getting Started; Working with Market Depth and Trades; High-Frequency Grid Trading (plus a cross-exchange comparison and a version simplified from GLFT); Impact of Order Latency; Order Latency Data; GLFT Market Making Model and Grid Trading; Making Multiple Markets; Risk Mitigation through Price Protection in Extreme Market Conditions; Level-3 Backtesting; Market Making with Alpha (Order Book Imbalance, Basis, APT); Queue-Based Market Making in Large Tick Size Assets; Fusing Depth Data; Accelerated Backtesting; Pricing Framework. [strong] — [GitHub README](https://github.com/nkaz001/hftbacktest)
- **GLFT tutorial.** It states that in the 5-day backtest the profits came from rebates, earned through high volume from posting quotes all the time. [strong] — [hftbacktest docs: GLFT MM Model and Grid Trading](https://hftbacktest.readthedocs.io/en/py-v2.1.0/tutorials/GLFT%20Market%20Making%20Model%20and%20Grid%20Trading.html)
- **Fee and queue configuration used across the tutorials**:
  - The fee model is `trading_value_fee_model(-0.00005, 0.0007)`, which is a -0.5 bps maker rebate and 7 bps taker fee. The docs say all backtests use the 0.005% rebate, "the highest market maker rebate available on Binance Futures". [strong]
  - The queue model is `power_prob_queue_model(2.0)` in Making Multiple Markets and `power_prob_queue_model(3)` in the 2025 OBI update. Both use `no_partial_fill_exchange()` and interpolated order latency taken from recorded live order-latency files (`intp_order_latency(latency_data)`).
  - Sources: [Making Multiple Markets](https://hftbacktest.readthedocs.io/en/latest/tutorials/Making%20Multiple%20Markets.html); [MM with Alpha: Order Book Imbalance (incl. "Update on Backtesting Results for 2025")](https://hftbacktest.readthedocs.io/en/latest/tutorials/Market%20Making%20with%20Alpha%20-%20Order%20Book%20Imbalance.html)
- **Probability Queue Position Models tutorial.** It compares SquareProbQueueModel (power 2), LogProbQueueModel2 and PowerProbQueueModel3 on the same GLFT strategy and reports Sharpe per asset for each model. That means the authors treat the choice of queue model as something that changes the results. I could not extract the numeric results. [strong source, numbers not retrieved] — [hftbacktest docs](https://hftbacktest.readthedocs.io/en/latest/tutorials/Probability%20Queue%20Models.html)
- **The 2025 OBI tutorial parameters** include half_spread = 80 and skew = 3.5 (BTCUSDT, tick 0.1). These are tutorial values, not recommendations. — [hftbacktest docs](https://hftbacktest.readthedocs.io/en/latest/tutorials/Market%20Making%20with%20Alpha%20-%20Order%20Book%20Imbalance.html)
- **GitHub discussion "Preventing losses on market spikes."** The advice there is to hedge so the net position stays close to flat across assets. [weak] — [Discussion #30](https://github.com/nkaz001/hftbacktest/discussions/30)

### Inferences
- The operator's "first in queue" assumption is the most optimistic setting there is. hftbacktest's power-probability models (p = 2 or 3) are a cheap, well-documented template to port to Rust: queue-ahead only shrinks from cancels in proportion to f(front)/(f(front)+f(back)), and trades at your price level eat the queue ahead of you. Expect the +2 bps at-fill edge to shrink and the adverse-selection share to grow once fills only happen after the queue ahead clears.
- hftbacktest results are not evidence that touch-quoting works at retail fees. With a 0.5 bps rebate replaced by a 0 to 2+ bps maker fee (Binance spot retail around 1 bps maker; Coinbase and Kraken retail maker fees are higher, not checked here), the same strategies would be shifted down by 0.5 to 2.5 bps per fill, on top of the current -1 to -1.5 bps.
- The "Market Making with Alpha" tutorials (OBI, basis, APT) are aimed at the same problem as the operator's -3 bps 5 s markout: shifting the reservation price with a short-horizon signal.

### Gaps
- I found no conference talk or podcast by nkaz001. The material is the docs and tutorials.
- Numeric Sharpe/PnL tables from the queue-model and GLFT tutorials were not pulled out of the notebooks.
- Whether any user reports live results that match hftbacktest's backtests was not found.

## Other frameworks: NautilusTrader, Tribeca, Freqtrade, Barter-rs, OctoBot, and queue/latency backtesting

### Takeaway
I found no substantive public talk by Chris Sellers (NautilusTrader) in this pass. NautilusTrader's docs show that its default fill model for limit orders is probabilistic (`prob_fill_on_limit`, `prob_slippage`), not a true queue-position model. A GitHub issue asks for queue-position simulation to be added. For queue and latency realism, hftbacktest is the reference, not Nautilus.

### Cited Findings
- **NautilusTrader `DefaultFillModel`.** The docs example uses `prob_fill_on_limit=0.2`, `prob_slippage=0.5`, `random_seed=42`, an L1_MBP book type and a `MakerTakerFeeModel`. [strong] — [NautilusTrader Fill Models docs](https://nautilustrader.io/docs/latest/concepts/backtesting/fill-models/)
- **NautilusTrader issue #2194, "Enhanced order-fill simulation in backtesting".** It asks for order queue position simulation and realistic book modeling (order arrivals and cancellations, partial fills). That suggests queue simulation was not native when the issue was opened. [strong] — [GitHub issue #2194](https://github.com/nautechsystems/nautilus_trader/issues/2194)
- **NautilusTrader docs** frame the data choice as a trade-off between cost and accuracy (L1 vs L2/L3). — [Backtest Data and Venues](https://nautilustrader.io/docs/latest/concepts/backtesting/data-and-venues/)
- **Chris Sellers** is the Founder & CEO of NautilusTrader. The search found only his LinkedIn, no talk. — [LinkedIn](https://au.linkedin.com/in/cjdsellers)

### Inferences
- If the operator copies a fill model, the hftbacktest queue models are a better fit than Nautilus's fixed-probability fill. A fixed 20% fill probability ignores the key fact that fills are adversely selected (you get filled more when price is about to move through you).

### Gaps
- No talks or interviews found for Tribeca, Barter-rs or OctoBot. Freqtrade is not MM and was skipped.
- No conference talk specifically on "building a backtester with queue/latency simulation" was found in this pass.

## DEX and new venues: Hyperliquid, Polymarket, Uniswap v3 / LVR, dYdX v4, Drift, Vertex

### Takeaway
Hyperliquid: base maker fees are positive (1.5 bps perps at tier 0). Rebates need more than 0.5% of total 14-day maker volume, which is out of reach for $10k-$100k. Jeff Yan's own advice is to either find alpha on Binance or specialize in a quirky smaller venue. Polymarket pays daily liquidity rewards with quadratic scoring by distance from the midpoint, and small makers can earn them, but the open-source maker bot's author warns it can lose money. Uniswap v3 passive LP: the LVR lectures and research show LPs lose to arbitrageurs at a rate set by volatility and in-range liquidity, and an empirical study found 49.5% of v3 LPs did worse than holding.

### Cited Findings

**Hyperliquid**
- **"Jeff Yan - High Frequency Crypto Market Making & the Hyperliquid Exchange" (Flirting with Models S6E2)**, host Corey Hoffstein, 8 May 2023, 1h12m. [strong, practitioner] Takeaways from the episode summary:
  - Making is infrastructure-heavy, taking is research-heavy.
  - Data normalization matters, and so does reading raw exchange data and timestamps.
  - Being slow 1% of the time can wipe out the P&L of the other 99%.
  - Toxic flow comes from sophisticated takers who pick off makers built to capture retail flow. It is worse in less liquid assets. Defenses are reactive (switch off on specific loss patterns) or proactive (predictive models).
  - Crypto exchange quirks (undocumented APIs, lagging venues, flipped fields) can pay more than refining models.
  - Advice for beginners: either make markets on Binance and focus on alpha, or pick a smaller exchange and master its quirks. Avoid the mid-tier exchanges, which have less volume but the same competition.
  - Having something small that works live should be everyone's top priority.
  - Sources: [YouTube](https://www.youtube.com/watch?v=HqCksxcX49w); [Podwise summary](https://podwise.ai/episodes/1269492)
- **Colossus profile "Beyond the Sky" (April 2026).** [weak-to-moderate, journalism]
  - Yan started Chameleon Trading with $10k.
  - HLP (community vault) ran Chameleon-style MM strategies, but on-chain it could not hedge broader market exposure, so early on it was effectively short a rising market.
  - Hyperliquid has never paid market makers directly.
  - It added a "speed bump" that makes it harder for the most aggressive latency firms to pick off makers. This lets makers show depth without being at the latency frontier, at a cost to Hyperliquid's own revenue.
  - HLP took over a liquidation in the JELLY market and was trapped while the price rose more than 500% in under an hour. HLP earned about $40M backstop-liquidating during the Oct 2025 cascade.
  - Source: [Colossus](https://colossus.com/article/beyond-the-sky-jeffrey-yan-hyperliquid/)
- **Hyperliquid fee docs.** [strong]
  - Perps tier 0 is 4.5 bps taker and 1.5 bps maker. Spot tier 0 is 7 bps taker and 4 bps maker. Volume tiers start at more than $5M and go up to more than $7B (14d).
  - Maker rebates are -0.1, -0.2 and -0.3 bps for more than 0.5%, 1.5% and 3.0% of 14-day weighted maker volume.
  - HYPE staking gives 5-40% discounts.
  - Fees go to the community (HLP, assistance fund, deployers).
  - Source: [Hyperliquid Docs: Fees](https://hyperliquid.gitbook.io/hyperliquid-docs/trading/fees)
- CoinDesk "Most Influential 2025" reports about $10B per day of Hyperliquid volume, 570k+ users and 11 core contributors. [weak, journalism] — [CoinDesk](https://www.coindesk.com/business/2025/12/19/most-influential-jeff-yan)

**Polymarket**
- **Official Liquidity Rewards docs.** [strong]
  - Order score is S(v,s) = ((v - s)/v)^2 * b, where v is the market's max qualifying spread (cents), s is the distance from the size-cutoff-adjusted midpoint, and b is the in-game multiplier. Each market has a `rewards_min_size` and `rewards_max_spread`.
  - Two-sided quoting is rewarded by Q_min = max(min(Q1,Q2), max(Q1/c, Q2/c)) with c = 3 when the midpoint is in [0.10, 0.90]. Outside that range, liquidity must be two-sided to score.
  - The book is sampled once a minute at a random offset (1,440 samples per UTC day). Rewards are paid daily at midnight UTC, minimum $1.
  - Source: [Polymarket docs: Liquidity Rewards](https://docs.polymarket.com/programs/liquidity-rewards)
- **Reward programs**: Polymarket announced $1M of liquidity rewards for crypto up/down markets alongside a move to Chainlink TWAP settlement. [weak, news] — [CryptoBriefing](https://cryptobriefing.com/polymarket-twap-upgrade-liquidity-rewards/). It also announced $1M for World Cup markets. [marketing] — [X @Polymarket](https://x.com/Polymarket/status/2065106042032132339)
- **poly-maker (warproxxx), an open-source maker-only bot for CLOB V2** focused on political markets. Its README says Polymarket MM is competitive and can lose money, and calls the bot a reference implementation and research harness, not a guaranteed-profitable system. It has a `--paper` mode. [strong, practitioner caveat] — [GitHub warproxxx/poly-maker](https://github.com/warproxxx/poly-maker)
- Third-party "make $20k on LP rewards" posts stress that placement beats size under quadratic scoring. [marketing] — [KuCoin news repost](https://www.kucoin.com/news/insight/POL/6a1e2ffd7e8a3c0007e861d4)

**Uniswap v3 / LVR**
- **"LVR in a minute with Tim Roughgarden"** (a16z crypto). A short explainer of LVR as the cost side of AMM liquidity provision. [strong] — [a16z crypto](https://a16zfrontier.com/posts/videos/lvr-in-a-minute-with-tim-roughgarden/)
- **Milionis, Moallemi, Roughgarden, Zhang, "Automated Market Making and Loss-Versus-Rebalancing"** (arXiv 2208.06046, 2022). This is the paper the LVR talks are based on. [strong]
  - LP P&L = market risk + (noise-trader fees - LVR). LVR is the adverse-selection cost relative to a rebalancing strategy that trades the same quantities at CEX prices.
  - LVR is non-negative, non-decreasing and path-dependent: it builds up faster when volatility is high.
  - For Uniswap v3, instantaneous LVR = (sigma^2 / 4) * sqrt(P) * L(P), where L(P) is the aggregate in-range liquidity, so only in-range liquidity pays LVR.
  - The authors recommend LVR over "impermanent loss / loss-vs-holding".
  - Sources: [arXiv HTML](https://arxiv.org/html/2208.06046); [RePEc](https://ideas.repec.org/p/arx/papers/2208.06046.html)
- **Empirical result**: of about 17,000 Uniswap v3 LP addresses studied, 49.5% lost compared with holding, and in 80% of pools analysed impermanent loss outweighed fees (Topaze Blue / Bancor study as reported by rekt.news; study date about late 2021, not verified on the primary). [moderate] — [rekt.news](https://rekt.news/uniswap-v3-lp-rekt); [CryptoSlate](https://cryptoslate.com/new-report-shows-50-of-uniswap-v3-liquidity-providers-are-losing-money/)

**dYdX v4, Drift, Vertex**: no relevant talks were retrieved in this pass. See Gaps.

### Inferences
- **Can small operators profit, per this material?**
  - Hyperliquid: not by passive touch-quoting on majors. Maker fees are positive at small size, and rebates need a market-share threshold that $10k-$100k cannot reach. The speed bump softens latency competition. That is the one structural feature that favors a tens-of-ms operator, but adverse selection from informed flow stays.
  - Yan's "small/quirky venue" advice fits Polymarket and HIP-3 long-tail markets more than BTC/ETH on Binance.
  - Polymarket: a subsidy-driven niche. Rewards are quadratic in distance from the midpoint, sampled each minute and pro-rata among competitors, so the return depends on competition per market and on adverse selection around news. It is not a spread-capture edge. A paper test is cheap (poly-maker has a paper mode), but this is a full venue pivot (binary outcome risk, not continuous-price MM).
  - Uniswap v3 passive LP is structurally short volatility through LVR. It only pays when noise-trader fees exceed sigma^2-scaled LVR, which is the same adverse-selection problem the operator already has, without the ability to cancel.
- The common thread across Hummingbot liquidity mining, Polymarket rewards and hftbacktest's rebate-driven GLFT results: published "profitable small-maker" setups nearly always rely on a subsidy (rewards or rebates), not on spread capture against informed flow at the touch.

### Gaps
- No dYdX v4, Drift or Vertex market-making talks or interviews were retrieved (tool-call budget). Their maker fee/rebate schedules and MM programs were not verified.
- No Polymarket practitioner interview with verifiable P&L was found. Reddit and YouTube "profit guides" were skipped as [marketing].
- The Hyperliquid speed-bump mechanism was described in journalism without parameters. The protocol docs on it were not retrieved.
- No HLP vault return series was retrieved.
- The full Flirting with Models transcript was not available, so takeaways come from a third-party summary.
