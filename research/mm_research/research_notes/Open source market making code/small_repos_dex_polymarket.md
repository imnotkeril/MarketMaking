# Smaller open-source MM repos, DEX market makers and Polymarket market makers (state as of 2026-11-28)

Context for the reader: our bot quotes one bid/ask at the touch on ETH/BTC (Binance, Coinbase, Kraken), retail fees, ~tens of ms home latency, 500 ms requote; edge at fill ~+2 bps, 5 s markout ~-3 bps, net ~-1 to -1.5 bps per fill. Repo stats below come from `gh api` / `gh search repos` on 2026-11-28 (stars, last push). Tags: [strong] = primary source / code / exchange docs; [weak] = secondary, single anecdote or unverified; [marketing] = vendor or promo content.

## 1. Avellaneda-Stoikov (AS) and GLFT implementations: parameter fitting, pitfalls

### Takeaway
Almost all AS/GLFT repos are simulations on synthetic Brownian prices with hand-set sigma/k/A/gamma; very few fit A and k from real trade-arrival data, and the one serious public calibration (hftbacktest's GLFT tutorial on Binance futures) reaches only break-even to small profit and only because it assumes the top 0.5 bps maker rebate. No repo in this group shows live net-of-fee profit; the most mature ones say so explicitly.

### Cited Findings
- fedecaccia/avellaneda-stoikov: 742 stars, last push 2023-07-06; pure simulation with fixed gamma=0.1, sigma=2, T=1, k=1.5, plus a PnL histogram from 1000 Monte Carlo runs. No calibration, fees or queue model [strong] — [README](https://github.com/fedecaccia/avellaneda-stoikov)
- Other AS replications, all synthetic or study-replication: mdibo/Avellaneda-Stoikov (153 stars, 2020), ragoragino/avellaneda-stoikov (95, 2017), im1235/ISAC (154, 2019, SAC RL tuning of risk aversion), keanekwa/Optiver-Ready-Trader-Go (108, 2023, competition simulator), KodAgge/Reinforcement-Learning-for-Market-Making (263, 2023) [strong for stats] — [gh search "avellaneda stoikov"](https://github.com/search?q=avellaneda+stoikov&type=repositories&s=stars)
- javifalces/HFTFramework (313 stars, pushed 2026-11-17): Java/Python L2-tick backtester used for an RL-on-top-of-AS paper. The README says it "has not been validated in a live trading environment" [strong] — [README](https://github.com/javifalces/HFTFramework)
- joaquinbejar/market-maker-rs (115 stars, pushed 2026-11-19, on crates.io): Rust library with AS, GLFT (exact and closed form), VPIN toxicity, an order-book-imbalance "signal quote", walk-forward causal calibration, and files `src/analytics/intensity.rs`, `src/backtest/fill_models.rs` and `src/strategy/calibration.rs`. The README says the "results in this repository are simulations and replays, not evidence of profit" [strong] — [README](https://github.com/joaquinbejar/market-maker-rs), [tree](https://github.com/joaquinbejar/market-maker-rs/tree/main/src). It is the closest Rust reference for our stack.
- GLFT-specific repos are tiny: kmrlab/algo-market-making (4 stars, 2025), 333Rosky/glft-market-making-lab (0 stars, 2026-07, "causal execution replay and state-dependent fill hazards"), plus a set of 0-star multi-language "ElNeMeR70/...gu-ant-lehalle" repos that look auto-generated [weak / probably spam] — [gh search "gueant lehalle"](https://github.com/search?q=gueant+lehalle&type=repositories)
- hftbacktest GLFT tutorial (the de-facto public reference; repo nkaz001/hftbacktest, 5,147 stars, pushed 2025-12-23) [strong] — [notebook](https://github.com/nkaz001/hftbacktest/blob/master/examples/GLFT%20Market%20Making%20Model%20and%20Grid%20Trading.ipynb):
  - Uses GLFT eqs. (4.6)–(4.7) of Guéant's "Optimal market making" ([arXiv 1605.01862](https://arxiv.org/abs/1605.01862)) because the asymptotic closed form "does not specify a terminal time", which fits 24/7 assets. This addresses the AS terminal-time-T problem on crypto.
  - Fits λ = A·exp(−kδ) by recording market-trade arrival depth per 100 ms step and running a linear regression of log λ on δ. Queue position is ignored: only trades that cross the quote count as fills.
  - Pitfall the author shows: the exponential fit "overestimates the trading intensity for the shallow range near the mid-price and underestimates it for the deep range", so the author refits on the near-mid range only. Example: about 1.86% of market trades per step would hit a quote 20 ticks away.
  - Result: "even when accounting for rebates, it can only achieve breakeven at best", and later "profits are generated through rebates". All backtests assume a 0.005% (0.5 bps) maker rebate, "the highest market maker rebate available on Binance Futures".
- napilch/optimal-market-making (3 stars, 2026-08): HJB derivation plus an empirical test on Nasdaq message-level data. Yaskoi/Optimal-Market-Making-on-Crypto-Markets (2 stars, 2026-04) is also small. Neither reports net-of-fee live results [weak, README-level only] — [gh search "optimal market making"](https://github.com/search?q=optimal+market+making&type=repositories&s=stars)

### Inferences
- Known pitfalls from the code we read:
  - Terminal time T on 24/7 markets: AS needs an arbitrary T. GLFT's asymptotic solution removes it.
  - A single exponential intensity curve misfits near the touch, which is exactly where we quote.
  - Fitting A and k from trades that cross a price level ignores queue position, so it overstates fills at the touch.
  - sigma is usually a rolling realized vol on mid.
- AS/GLFT controls inventory. It produces no alpha. With adverse selection at -3 bps over 5 s and no rebate, no choice of gamma or k turns our quotes positive. hftbacktest's own result (break-even with +0.5 bps rebate on Binance futures) is consistent with our -1 to -1.5 bps per fill at retail fees.

### Gaps
- No repo found with a published, live, net-of-fee AS/GLFT track record.
- No repo found that systematically compares k-estimation methods (trade-arrival vs. fill-based vs. queue-aware) on crypto.

## 2. Queue-position models, microprice, order-book imbalance (OBI), OFI, DeepLOB

### Takeaway
The microprice and OBI repos are estimators or prediction studies. DeepLOB-style repos report classification accuracy, not net P&L. The only public OBI market-making backtest with costs (hftbacktest) shows OBI "continues to work" but with thin per-trade returns that depend on the 0.5 bps rebate.

### Cited Findings
- sstoikov/microprice (488 stars, last push 2021-01-10): the author's notebook plus two data files for "The Micro-Price" paper ([SSRN 2970694](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=2970694)). It is an estimator of fair price from imbalance and spread state, with no trading or fee P&L [strong] — [README](https://github.com/sstoikov/microprice)
- Microprice derivatives: grayvalley/microprice-calibration (65 stars, 2021, calibrated on BitMEX quotes), shaileshkakkar/MicroPriceIndicator (79, 2018), alexandrebrilhante/microprice (3, 2026, JAX). All are estimation only [strong for stats] — [gh search "microprice"](https://github.com/search?q=microprice&type=repositories&s=stars)
- OFI repos are small and mostly equity/research: shubhamcodez/Market-Impact-Model (38 stars, 2024), twowaymind/orderflow-metrics (15, 2026, TypeScript OFI/depth/trade imbalance), phancongdong/orderbook-l2-ofi (6, 2026). None reports MM P&L [strong for stats] — [gh search "order flow imbalance"](https://github.com/search?q=order+flow+imbalance&type=repositories&s=stars)
- DeepLOB: zcakhaa/DeepLOB (624 stars, last push 2021-07), Jeonghwan-Cheon/lob-deep-learning (162, 2022), yuxiangalvin/DeepLOB-Model-Implementation-Project (98, 2021). These are classification-accuracy notebooks (FI-2010-style labels) [strong for stats] — [gh search "DeepLOB"](https://github.com/search?q=DeepLOB&type=repositories&s=stars)
- Briola, Bartolucci and Aste, "Deep limit order book forecasting: a microstructural guide" (Quantitative Finance, 2025) argue that "traditional machine learning metrics fail to adequately assess the quality of forecasts" in the LOB context. They propose judging models on whether they forecast complete, executable transactions [strong, peer-reviewed] — [T&F](https://www.tandfonline.com/doi/full/10.1080/14697688.2025.2522911), [arXiv 2403.09267](https://arxiv.org/abs/2403.09267)
- hftbacktest "Market Making with Alpha – Order Book Imbalance" notebook [strong] — [notebook](https://github.com/nkaz001/hftbacktest/blob/master/examples/Market%20Making%20with%20Alpha%20-%20Order%20Book%20Imbalance.ipynb):
  - Again assumes the 0.5 bps rebate.
  - Out of sample, return per trade "drops from 0.0139% to 0.0086%, including the 0.005% rebates". So about 0.36 bps per trade excluding the rebate, before any real-latency haircut.
  - Says outright that a volume-for-rebate strategy "may not be profitable or may incur losses" on its own.
- The same repo has "Probability Queue Models" and "Queue-Based Market Making in Large Tick Size Assets" notebooks. These are the main open-source queue-position fill models (probabilistic queue advancement on cancels) [strong, exists in tree] — [hftbacktest examples](https://github.com/nkaz001/hftbacktest/tree/master/examples)
- market-maker-rs ships a "causal, bounded quote adjustment from order book imbalance" (`strategy::signal_quote`). It is a simulation only [strong] — [README](https://github.com/joaquinbejar/market-maker-rs)

### Inferences
- OBI and microprice are the right kind of fix for our adverse selection: lean the quote toward the microprice, or pull the side that imbalance says is about to be run over. The public evidence, though, puts the attainable gain at sub-bp per trade, and it relies on rebates plus colocated latency.
- Our 5 s markout of -3 bps is far bigger than any OBI edge shown in public code. An OBI tweak alone is unlikely to close a 1–1.5 bps per-fill gap at retail fees and home latency.
- DeepLOB accuracy numbers say nothing about MM profitability.

### Gaps
- No open-source repo found that reports live crypto MM P&L from an OBI, microprice or OFI signal net of fees and real latency.
- I did not read the DeepLOB notebooks' exact accuracy numbers (out of scope for profitability).

## 3. Hyperliquid, other on-chain CLOBs, and AMM LP management

### Takeaway
On Hyperliquid, makers pay a positive fee until very high volume. Rebates (-0.1 to -0.3 bps) go only to accounts with more than 0.5% of all maker volume, about $385M of maker volume per 14 days at late-2026 exchange volume, so a small operator pays 1.5 bps maker / 4.5 bps taker at the base tier. The public HL MM code is toy-level. The one transparent small-operator live log (djienne's cross-exchange bot) shows tiny dollar results with negative gross bps on maker-hedge routes. Passive Uniswap v3 LP in 2026 lost to LVR in aggregate.

### Cited Findings
**Hyperliquid fees (exchange docs, page last updated about 3 months ago) [strong]** — [HL docs: Fees](https://hyperliquid.gitbook.io/hyperliquid-docs/trading/fees)
- Perps base tier (14d weighted volume $0): taker 0.045%, maker 0.015%.
- Maker fee by tier: >$5M 0.012%, >$25M 0.008%, >$100M 0.004%, and 0.000% from >$500M upward. Taker fee at >$7B is 0.024%.
- Spot volume counts 2x toward tiers.
- HYPE staking discounts run from 5% (>10 HYPE) to 40% (>500k HYPE).
- Maker rebates depend on 14d share of maker volume: >0.5% → -0.001%, >1.5% → -0.002%, >3.0% → -0.003%.
- HIP-3 "growth mode" markets cut all-in fees by at least 90%, with taker 0.0045%–0.009%. Rebates and volume credit are also cut by at least 90%.
- Fees go to HLP, the assistance fund (HYPE buyback/burn) and deployers.

**Hyperliquid volume and HLP**
- Rebate-tier threshold: HL's API showed about $77B of exchange volume in the two weeks to 2026-10-28, so tier 1 needs roughly $385M of credited maker volume in 14 days [weak, third-party guide] — [hyperliquidguide.com/pro](https://hyperliquidguide.com/pro)
- HLP's share of maker volume: an X post claims "over a period of 14 months, HLP went from being 100% of the maker volume to nearly 0%", meaning external professional makers now dominate [weak, single social post] — [X @sam_battenally](https://x.com/sam_battenally/status/1966824691638980716)

**Hyperliquid MM code**
- hyperliquid-dex/hyperliquid-python-sdk (1,896 stars, pushed 2026-11-25) [strong] — [examples/basic_adding.py](https://github.com/hyperliquid-dex/hyperliquid-python-sdk/blob/master/examples/basic_adding.py)
  - `examples/basic_adding.py` is "a very basic adding strategy".
  - It rests orders DEPTH=0.3% (30 bps) away from best bid/offer and cancels/replaces only if more than 50% of that distance off target.
  - MAX_POSITION is 1 ETH and POLL_INTERVAL is 10 s.
  - It has no pricing model, no fee or adverse-selection logic, and no P&L claim.
- chainstacklabs/hyperliquid-trading-bot (87 stars, pushed 2026-11-24): a grid bot, not MM, testnet-first and "for educational and research purposes". The README funnels to Chainstack nodes/faucet via UTM links [marketing] — [README](https://github.com/chainstacklabs/hyperliquid-trading-bot)
- Community HL MM repos are tiny: zer0cache/hyperliquid-market-maker-bot (15 stars), btorressz/hyperamm (4), GHR600/Hyperliquid-Market-Making (2), and several 0-star 2026 repos [strong for stats] — [gh search](https://github.com/search?q=hyperliquid+market+maker&type=repositories&s=stars)

**djienne/CROSS_EXCHANGE_MARKET_MAKING_RUST (12 stars, pushed 2026-11-17)** [strong as a primary operator log; tiny sample] — [README](https://github.com/djienne/CROSS_EXCHANGE_MARKET_MAKING_RUST), [CALIBRATION.md](https://github.com/djienne/CROSS_EXCHANGE_MARKET_MAKING_RUST/blob/HEAD/LIGHTER_ASTER_BOT/CALIBRATION.md)
- What it is: Rust, Aster/Lighter/Hyperliquid, XEMM (quote on Aster, hedge on Lighter/HL) plus taker-taker arbitrage. Its sibling XEMM_CROSS_EXCHANGE_MARKET_MAKING_PACIFICA_HYPERLIQUID has 21 stars. It includes a dry-run "twin" fed by live data and a dated live calibration log.
- Measured latency and fees, Windows host: ~250 ms ping to Aster/Lighter; an Aster order call takes ~350 ms; an HL IOC result takes ~0.9–1.2 s with HL taker fee 4.5 bps; Lighter taker fee is 0.
- 2026-09-30 live XEMM trials ($13 clips, $40 caps):
  - Gross per logical trade: HYPE -1.76 bps live (twin -2.61); HYPE-HL +0.81 bps live (twin -2.31).
  - Execution net: -$0.011 and -$0.0096.
  - The author writes: "operational checks with limited market coverage, not evidence of profitability".
- Later taker-taker route CASHCAT-LH, live on a Tokyo VPS:
  - 2026-10: premium sales kept about 77–79% of their edge for small positive $ (e.g. 18 trades +$0.248).
  - Gaps first seen at decision time lost 15.7 bps on average because "those gaps open when Lighter moves first, and they close before the hedge lands". This led to a 500 ms confirmation hold.
  - Trades after a >40 bps move in the prior 1.5 s netted -8.5 bps on average; the other 29 trades netted +4.8 bps. This led to `max_prior_move_bps=40`.
  - The day's profit was capped by inventory: one-way flow fills the cap.
  - Total P&L is cents to dollars.

**Drift and dYdX**
- Drift keeper bots: drift-labs/keeper-bots-v2 now resolves to velocity-exchange/keeper-bots-v2 (149 stars), archived, last push 2026-06-23. It contains `src/bots/jitMaker.ts`, `floatingMaker.ts`, `makerBidAskTwapCrank.ts` and `experimental-bots/swift/makerExample.ts`. These are JIT-auction makers that fill taker orders during Drift's Dutch auction [strong for code existence; profitability not stated] — [repo](https://github.com/velocity-exchange/keeper-bots-v2)
- dYdX v4: dydxprotocol/v4-clients (120 stars, pushed 2026-11-18) is the client SDK. No dedicated public dYdX v4 market-maker repo showed up in GitHub search ("dydx v4 market maker" returned nothing) [strong for absence in search] — [repo](https://github.com/dydxprotocol/v4-clients)

**AMM LP vs LVR**
- Uniswap v3 tooling: Uniswap/v3-periphery (1,332 stars), charmfinance/alpha-vaults-contracts (130, last push 2021), DefiLab-xyz/uniswap-v3-backtest (63, 2022). Most open "range rebalancer" repos are small and stale [strong for stats] — [gh](https://github.com/charmfinance/alpha-vaults-contracts)
- 2026 preprint "Fee APR ranks liquidity pools backwards: realized loss-versus-rebalancing and passive returns on Uniswap v3" [moderate: preprint, not peer-reviewed] — [SSRN](https://papers.ssrn.com/sol3/Delivery.cfm/7499641.pdf?abstractid=7499641&mirid=1), [ResearchSquare PDF](https://assets-eu.researchsquare.com/files/rs-11118453/v1/91411284-706c-488b-90dd-1f5e8b4cde81.pdf)
  - Over 2026 to date, passive LP was unprofitable: $119.8M of fees against $153.9M of realized LVR.
  - By chain: Ethereum (31 pools, $80.9B volume) net -$19.1M, negative in 75.9% of weeks; Arbitrum net -$6.4M, negative in 83.3% of weeks; Base net -$10.1M, negative in 84.4% of weeks.
  - By fee tier: 0.05% pools net -$12.5M (fees $18M vs LVR $30M); 0.3% pools net -$7.2M; the 0.01% tier was roughly flat (+$0.12M).
- A secondary summary claims LPs lose about 3.125 bps per day to LVR, about 11% a year, on a representative pool [weak, vendor support article] — [Eco support](https://eco.com/support/en/articles/12151735-impermanent-loss-explained-and-lvr-the-pro-version)
- An arXiv study ([2404.05803](https://arxiv.org/html/2404.05803v1), "Measuring Arbitrage Losses and Profitability of AMM Liquidity") covers v2 and v3. I saw only the search snippet [weak].

### Inferences
- HL economics for us, at the base tier:
  - Maker fee is 1.5 bps, versus a rebate only for top-share firms. That is worse than our current retail CEX maker economics, unless we stake heavily (40% off needs 500k HYPE) or reach >$500M per 14 days to get 0% maker.
  - The ~1 s HL action latency from a home or Windows host (djienne) is far worse than CEX latency, so adverse selection would be worse.
- The realistic HL niches are HIP-3 growth-mode markets (90% lower fees, thin competition) and long-tail perps where pro MMs are absent. Neither has public profitability evidence.
- Passive AMM LP on majors is negative-EV against LVR. Active range rebalancing does not remove LVR; it only changes fee capture and gas.
- Cross-venue arbitrage with a slow hedge leg loses when the hedge venue's book is stale. djienne measured this directly, and it is the same lead-lag adverse selection our bot sees.

### Gaps
- No public P&L found for any community HL MM bot.
- HLP's current APR and maker share were not verified from a primary source; the X claim is unverified.
- Vertex and Paradex MM repos were not searched: out of tool budget. As far as I know Vertex wound down in 2025, but I have no source for that, so treat it as unverified.
- dYdX v4 maker fee or rebate tiers were not fetched.
- Drift's reason for the org rename/archive was not checked; do not speculate.

## 4. Polymarket market-making bots and reward mechanics

### Takeaway
Polymarket MM income for small operators was mostly liquidity-reward farming, not spread capture. The best-known open-source author (warproxxx, X @defiance_cr) made $200 to $700–800 per day at peak in early 2025. He then added an explicit "not profitable in today's market… will lose money" disclaimer (Jan–Apr 2026) as competition grew. A July 2026 rewrite (CLOB V2) softened this to "competitive and can lose money". Rewards use a quadratic score that is boosted for two-sided quotes, and the newer maker-rebate program needs at least $200k of 30-day weighted maker volume.

### Cited Findings
**Repos**
- Polymarket/poly-market-maker (331 stars, last push 2024-07-05, effectively stale): the official "market maker keeper for the Polymarket CLOB", "experimental". Two strategies, Bands and AMM. Every `sync_interval` (default 30 s) it fetches the CLOB midpoint, computes target orders, then cancels and replaces. There is no fair-value model beyond mid [strong] — [README](https://github.com/Polymarket/poly-market-maker)
- warproxxx/poly-maker (1,541 stars, pushed 2026-07-09) [strong] — [repo](https://github.com/warproxxx/poly-maker), [README at 03701339](https://github.com/warproxxx/poly-maker/blob/03701339/README.md), [README at bfacef31](https://github.com/warproxxx/poly-maker/blob/bfacef31/README.md)
  - README history: published 2025-03-31. A commit on 2026-01-17 titled "Update README with profitability disclaimer" says "In today's market, this bot is not profitable in its current form… Given the increased competition in polymarket, i don't see a point playing with this unless you are willing to dedicate a large amount of time". By 2026-04-06 the wording was "this bot is not profitable and will lose money".
  - 2026-07 rewrite for CLOB V2, focused on political markets:
    - Maker-only, post-only quoting.
    - Fair value is a depth-weighted microprice nudged by an EWMA of signed trade flow.
    - Reservation price r = FV − skew(inventory); half-spread δ = base + c_vol·σ + c_tox·toxicity, where toxicity is a per-fill markout EWMA.
    - It posts BUY-YES at r−δ and BUY-NO at (1−r)−δ, so a filled pair merges back to USDC at locked edge 1−p−q.
    - A regime machine switches between QUIET (farm rewards in-band), TRENDING, EVENT (pull quotes), REDUCE_ONLY and HALTED.
    - Its market selector scores reward plus rebate income against vol/spread risk.
    - New README warning: "Market making on Polymarket is competitive and can lose money… not a guaranteed-profitable product".
- Polymarket's own newsletter interview with @defiance_cr [moderate: venue's own publication, self-reported numbers] — [news.polymarket.com](https://news.polymarket.com/p/automated-market-making-on-polymarket)
  - He started with $10k earning about $200/day and reached "$700-800 daily at peak", which the interview attributes to the liquidity-rewards program.
  - His stated edge: "Polymarket's reward system isn't perfectly calibrated to risk. Some markets barely move but offer huge rewards relative to their volatility."
  - He then shut it down and open-sourced it. His X thread: [x.com/defiance_cr/status/1906774862254800934](https://x.com/defiance_cr/status/1906774862254800934), not fetched.
- Other Polymarket MM repos are small or promotional:
  - dexorynlabs/polymarket-trading-bots (229 stars, "production-grade… copy trading bot with live PnL proof") [marketing].
  - 0xbrutusdev/polymarket-5min-crypto-trading-bot (70) [marketing].
  - miladhist/polymarket-market-maker (17), elielieli909/polymarket-marketmaking (59, 2021), OrderBookTrade/GhostGuard (12, "ghost fill detection… verifies every CLOB fill on-chain").
  - holypolyfoundation/bs-p (160 stars, 2026-07): AVX-512 "Logit Jump-Diffusion + Avellaneda-Stoikov in logit space" kernel [weak; star count may be inflated, no P&L].
  - Source: [gh search](https://github.com/search?q=polymarket+market+maker&type=repositories&s=stars)
- A Reddit r/algotrading post "I open-sourced my Polymarket market-making bot (MIT)" mentions reworking a Rust version for markets "with decent rewards – weather, stocks" [weak] — [reddit](https://www.reddit.com/r/algotrading/comments/1v2oyv1/i_opensourced_my_polymarket_marketmaking_bot_mit/)

**Liquidity-rewards mechanics (Polymarket docs)** [strong] — [docs: Liquidity Rewards](https://docs.polymarket.com/programs/liquidity-rewards)
- Rewards are paid daily at midnight UTC, with a $1 minimum payout.
- Each market sets a max spread v (cents) and a min size.
- Order score is S(v,s) = ((v−s)/v)²·b, where s is the distance from the size-cutoff-adjusted midpoint and b is an in-game multiplier.
- The side scores Q_one and Q_two sum the scores across YES and complement-NO books.
- For a midpoint in [0.10, 0.90]: Q_min = max(min(Q_one, Q_two), max(Q_one/c, Q_two/c)) with c = 3.0, so one-sided quotes earn a third. Outside that band, only two-sided quotes score.
- Payout is the share of Q_n across makers, sampled over time.
- On markets with a taker delay (sports after game start), orders count only after resting for that delay.
- A past special allocation (August, now ended) put $1M into crypto 5-min/15-min/4-h TWAP markets: 5-min $550k, of which BTC $300k.

**Maker-rebates program (Polymarket docs)** [strong] — [docs: Maker Rebates](https://docs.polymarket.com/programs/maker-rebates.md)
- Taker fees fund a rebate paid daily in pUSD.
- Tiers by 30-day maker weighted volume wV = C·p·(1−p): under $200k 0%; $200k–1M 3%; $1–4M 7%; $4–10M 10%; at least $10M 15% of the taker fees generated by your fills.
- Taker fee rate by category, with maker fee 0 everywhere: 0.05 for BTC 5/15-min up/down, sports, finance, tech, election politics and combos; 0.01 for other crypto, non-election politics, economics, culture, weather and mentions; 0 for geopolitics.
- Fee per fill is C × feeRate × p(1−p).
- Fee-free markets earn no rebate.

### Inferences
- Polymarket MM profit for small bots came from mis-priced reward pools relative to volatility. Once competitors priced that in, it went away, so this is a decaying, crowded edge.
- Spread capture alone suffers the same adverse selection as ours, and worse around news. That is why poly-maker's rewrite pulls quotes on EVENT regimes and uses markout-based toxicity, which is the same idea as our regime multiplier.
- At small size, the maker rebate is 0% below $200k of 30-day weighted volume. Even at Tier 1 (3% of a fee that is at most 0.05·p(1−p)), it is negligible versus inventory risk.
- The remaining small-operator angle is reward farming in low-volatility, high-reward markets, with fills treated as a cost. It needs constant market selection and gives no structural guarantee.

### Gaps
- No independent, audited P&L for any Polymarket MM bot. The $700–800/day figure is self-reported, from early 2025, in Polymarket's own publication.
- warproxxx's GitHub issues contained no P&L or profitability threads (searched titles).
- The current total size of Polymarket reward pools was not retrieved.

## 5. Cross-exchange / lead-lag MM and arbitrage repos

### Takeaway
Open-source cross-exchange MM is thin. Hummingbot (21,417 stars, pushed 2026-11-27) is the large framework with a cross-exchange MM strategy, and another researcher likely covers it. The best small-repo evidence is djienne's XEMM/arbitrage logs: with a 0.5–1 s hedge leg, a lead-lag edge is eaten when the faster venue moves first, and only filtered, confirmed gaps made a few dollars. Dedicated "Binance as lead, quote the slow venue" repos are near-nonexistent in public.

### Cited Findings
- gh search "cross exchange market making": djienne/XEMM_CROSS_EXCHANGE_MARKET_MAKING_PACIFICA_HYPERLIQUID (21 stars, 2026-09), djienne/CROSS_EXCHANGE_MARKET_MAKING_RUST (12, 2026-11), mmletgo/HFtrade (7), asped23/market-making-system (0). "binance lead lag" returned one 0-star repo (LightoninT/testrun2). "lead lag market making" returned nothing [strong for stats] — [gh search](https://github.com/search?q=cross+exchange+market+making&type=repositories&s=stars)
- djienne live log (details in section 3) [strong primary log, tiny sample] — [CALIBRATION.md](https://github.com/djienne/CROSS_EXCHANGE_MARKET_MAKING_RUST/blob/HEAD/LIGHTER_ASTER_BOT/CALIBRATION.md)
  - XEMM gross per trade was -1.8 bps (Aster–Lighter) and +0.8 bps (Aster–HL) in live trials.
  - Arbitrage gaps opened by the leading venue lost 15.7 bps on average when traded at first sight.
  - Requiring the gap to persist 500 ms on the hedge venue's own book stamps, and skipping trades after a >40 bps move in the prior 1.5 s, turned the remaining trades positive: +4.8 to +7.1 bps per trade on dozens of trades, cents-to-dollars P&L.
  - The author repeatedly states the results are not proof of profitability.
- hftbacktest has a "Market Making with Alpha – Basis" notebook, which uses a cross-instrument basis as alpha [strong for existence] — [examples](https://github.com/nkaz001/hftbacktest/tree/master/examples)
- Hummingbot (21,417 stars, last push 2026-11-27) is the dominant open framework, including cross-exchange MM [strong for stats] — [repo](https://github.com/hummingbot/hummingbot)

### Inferences
- Our S3-E02/E03 lead-venue experiments (Binance-led fair value and side pull) failed the 0.3 bps backtest bar. That matches the public picture: lead-lag value goes to whoever reacts fastest. From home latency we are the slow quote being picked off, not the fast one doing the picking.
- The djienne log suggests the one structure that worked for a slow operator. The bot does not quote. It takes only persistent, confirmed dislocations between two slow venues (Lighter, with zero taker fee, and HL), with spike filters. Size is capped by one-way inventory.

### Gaps
- No public repo found that documents profitable Binance-led quoting on Coinbase or Kraken.
- Hummingbot cross-exchange MM user P&L evidence was not checked (likely in another researcher's scope).
- Vertex and Paradex were not covered.
