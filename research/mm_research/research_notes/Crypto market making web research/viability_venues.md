# Crypto market making viability for a small operator, by venue and instrument

Scope: open-web sources only (no YouTube or GitHub). Gathered 2026-11-28. Every fee number below is tied to the page it came from; where a page showed no date, the fee is "as seen 2026-11". Reliability tags: [strong] = official exchange/protocol page or peer-reviewed/arXiv paper; [weak] = third-party aggregator or blog; [marketing] = exchange self-promotion or a vendor blog.

Bot context, used for the inferences below: one bid and one ask at the touch, BTC/ETH-USDT spot on Binance/Coinbase/Kraken, 500 ms requote, home latency 10-50 ms, $10k-$100k capital. Measured: about +2 bps edge at fill and about -3 bps 5 s markout, so about -1 to -1.5 bps net per fill before fees.

## Q1. Fee schedules, maker rebate tiers and MM-program requirements (with turnover math)

### Takeaway
No venue pays a maker rebate to a $10k-$100k account. Every rebate tier needs either (a) a share of total exchange maker volume, typically 0.05%-1.5% (for Binance, Hyperliquid and Bybit/OKX-style programs this means tens to hundreds of millions of USD a week), or (b) tens to hundreds of millions in 30-day volume. The best a small account can realistically get is a 0 bps maker fee: on MEXC by default [marketing], on Kraken spot at $10M or more in 30-day volume, and on Binance through Spot Maker Program enrollment (the qualification is ambiguous, see below). On a regular account, the base maker fee on Binance BTC/USDT spot is 10 bps (7.5 bps with BNB), not ~0. The bot's fee assumption should be checked.

### Cited findings

**Binance spot (standard VIP schedule, page as seen 2026-11)** [strong]
- Regular (< $1M 30-day volume): maker/taker 0.100% / 0.100% (10 / 10 bps); with the BNB 25% discount, 7.5 / 7.5 bps. USDC pairs: maker "Standard", taker 0.095% — [Binance Spot Trading Fee Rate](https://www.binance.com/en/fee/trading)
- VIP1 ≥ $1M and ≥ 5 BNB: 9.0/10 bps. VIP2 ≥ $5M and ≥ 25 BNB: 8.0/10 bps. VIP3 ≥ $20M and ≥ 100 BNB: 4.0/6.0 bps. VIP4 ≥ $75M: 4.0/5.2 bps. VIP5 ≥ $150M: 2.5/3.1 bps. VIP6 ≥ $400M: 2.0/2.9 bps. VIP7 ≥ $800M: 1.9/2.8 bps. VIP8 ≥ $2B: 1.6/2.5 bps. VIP9 ≥ $4B and ≥ 5,500 BNB: 1.1/2.3 bps (0.825/1.725 bps with BNB) — [Binance Spot Trading Fee Rate](https://www.binance.com/en/fee/trading)
- Even VIP9, at $4B a month, has a positive maker fee on the standard schedule. A rebate is only available through the Liquidity Provider program — [Binance Spot Trading Fee Rate](https://www.binance.com/en/fee/trading)

**Binance Spot Liquidity Provider / Spot Maker Program** [strong]
- The VIP portal says "Participants will receive 0 maker fee by enrollment and have a chance to earn rebates if qualified for higher performance tiers." — [Binance VIP Portal Liquidity Hub](https://www.binance.com/en/vip-portal/liquidity-hub)
- Tier 1: weekly maker volume share ≥ 0.05% OR weekly maker volume ≥ $25,000,000 → 0.0000% maker. Tier 2: ≥ 0.15% → -0.40 bps. Tier 3: ≥ 0.50% → -0.60 bps. Tier 4: ≥ 1.00% → -0.80 bps. Taker fee stays at the standard VIP rate — [Binance VIP Portal Liquidity Hub](https://www.binance.com/en/vip-portal/liquidity-hub)
- Upgrade announced 2026-11-16. It added separate qualification paths: share of BTC & ETH pairs ≥ 0.05%, or share excluding BTC & ETH pairs ≥ 0.05%. Shares are measured weekly against total Binance spot maker volume — [Binance announcement 2026-11-16](https://www.binance.com/en/support/announcement/detail/fdf0711ce61345e697e3dbc067b32e40)
- A Binance Square post says it is "not a casual retail rebate"; self-trades do not count [weak] — [Binance Square](https://www.binance.com/en/square/post/389796452980839)
- Enrollment requires completed verification and 2FA — [Binance VIP Portal](https://www.binance.com/en/vip-portal/liquidity-hub)

**Binance USDⓈ-M Futures LP program** [strong]
- Tiers by weekly USDⓈ-M maker volume share: ≥ 0.20% → -0.3 bps; ≥ 0.60% → -0.4 bps; ≥ 1.50% → -0.5 bps. Alternative paths: share excluding BTC/ETH, or "Quote Ranking" (Top 25-40% → -0.3 bps, Top 10-25% → -0.4 bps, Top 10% → -0.5 bps) — [Binance VIP Portal](https://www.binance.com/en/vip-portal/liquidity-hub)
- The 2025-11-03 upgrade added a ≥ 0.10% BTC/ETH-pairs path and lowered the threshold for the excluding-BTC/ETH path from 0.10% to 0.05%. Rebates are updated weekly, for the window 2025-11-11 to 2026-02-02 — [Binance announcement 2025-11-03](https://www.binance.com/en/support/announcement/detail/cde392fe431a4045a951d40d7498abbc)
- COIN-M: ≥ 1.0% share → -0.5 bps; ≥ 2.0% → -0.8 bps — [Binance VIP Portal](https://www.binance.com/en/vip-portal/liquidity-hub)
- The USDⓈ-M futures fee page says all regular and VIP1-9 users get 0 maker fee and up to 50% off taker fees on U (United Stable)-margined contracts. This is a promotion; scope and dates were not verified — [Binance USDⓈ-M Futures Fee Rate](https://www.binance.com/en/fee/futureFee)

**Coinbase** [strong for the official pages]
- Coinbase Exchange (institutional) tiers, from the official help page snippet: $10K-$50K: 40/25 bps taker/maker; $50K-$100K: 25/15; $75M-$250M: 10/3; $250M-$400M: 6/0. Stable pairs: 0.10-0.45 bps — [Coinbase Exchange fees](https://help.coinbase.com/exchange/trading-and-funding/exchange-fees)
- Advanced Trade, older schedule per an aggregator: $0-10K: 40/60 bps maker/taker; $10K-50K: 25/40; $50K-100K: 15/25; $100K-1M: 10/20; $1M-15M: 8/18; $15M-75M: 6/16; $75M-250M: 3/10; $250M-400M: 0/6; $400M+: 0/4 [weak] — [BitDegree Coinbase fees](https://www.bitdegree.org/crypto/tutorials/coinbase-fees)
- Blog of **2026-09-16**: new base rates are US 0.50% maker / 0.90% taker; EU/UK 0.25% / 0.50%; Brazil, India and other international markets 0.09% / 0.10%. VIP8 spot can go as low as 0/2 bps. Tiers now start at $10,000 qualifying volume. International perps offer maker rebates "up to 0.4bps at higher VIP tiers in eligible jurisdictions", and equity perps have promotional pricing of 0 bps maker / 1 bps taker — [Coinbase blog 2026-09-16](https://www.coinbase.com/blog/were-lowering-fees-for-many-active-traders-on-coinbase-advanced)
- A US retail maker on Coinbase pays 50 bps at base and needs about $250M a month to reach 0 bps. This alone explains why the bot's Coinbase P&L is the worst — [Coinbase blog](https://www.coinbase.com/blog/were-lowering-fees-for-many-active-traders-on-coinbase-advanced), [Coinbase Exchange fees](https://help.coinbase.com/exchange/trading-and-funding/exchange-fees)

**Kraken Pro (page as seen 2026-11)** [strong]
- Spot maker/taker by 30-day volume: $0+: 40/80 bps; $2.5K+: 30/60; $10K+: 22/38; $25K+: 20/35; $50K+: 15/30; $100K+: 12/25; $250K+: 10/22; $500K+: 8/20; $1M+: 6/18; $2.5M+: 4/15; $5M+: 2/12; **$10M+: 0/10**; $50M+: 0/9; $100M+: 0/8; $250M+: 0/7; $400M+: 0/6; $500M+: 0/5 — [Kraken Pro fees](https://www.kraken.com/pro/fees)
- Futures maker/taker: $0+: 2/5 bps … $100M+: 0/2 bps; $250M+: -0.2 bps maker; $400M+: -0.3; $1B+: -0.4; $5B+: -0.5 bps maker / 0.6 bps taker — [Kraken Pro fees](https://www.kraken.com/pro/fees)
- xStocks: 0 maker from $0; maker rebate from $50M (-0.3 bps) up to -1.0 bps at $1B+. Stablecoin/FX pairs: 0 maker, 1 bps taker — [Kraken Pro fees](https://www.kraken.com/pro/fees)
- Caveat: the scraped layout interleaves spot and futures columns, and a third column shows an "assets on platform" alternative threshold. Verify on the live page.

**Hyperliquid (docs and guides, 2026)** [strong for docs, weak for guide numbers]
- Perps tiers by 14-day weighted volume (spot volume counts double): <$5M: 1.5/4.5 bps maker/taker; >$5M: 1.2/4.0; >$25M: 0.8/3.5; >$100M: 0.4/3.0; **>$500M: 0/2.8**; >$2B: 0/2.6; >$7B: 0/2.4 — [hyperliquidguide.com/pro](https://hyperliquidguide.com/pro) [weak]; table structure confirmed at [Hyperliquid Docs: Fees](https://hyperliquid.gitbook.io/hyperliquid-docs/trading/fees) [strong]
- Spot base: 4.0 maker / 7.0 taker bps; tiers fall to 0 maker at >$500M — [Dwellir](https://www.dwellir.com/blog/hyperliquid-fees-explained) [weak]
- Maker rebates depend on share of 14-day weighted maker volume: >0.5% → -0.1 bps; >1.5% → -0.2 bps; >3.0% → -0.3 bps — [Dwellir](https://www.dwellir.com/blog/hyperliquid-fees-explained), [hyperliquidguide](https://hyperliquidguide.com/pro) [weak]
- "The first rebate tier takes roughly $385 million of credited maker volume in 14 days" — [hyperliquidguide/pro](https://hyperliquidguide.com/pro) [weak]
- HIP-3 "growth mode" cuts fees about 90% (maker about 0.3 bps, taker about 0.9 bps), but volume credit and rebates also drop 90% — [hyperliquidguide/pro](https://hyperliquidguide.com/pro) [weak]; formula in [Hyperliquid Docs](https://hyperliquid.gitbook.io/hyperliquid-docs/trading/fees) [strong]
- Stable-stable spot pairs: 80% lower taker fees and rebates. Aligned-quote assets: 50% better rebates, but as of 2026-10-07 none were live on mainnet — [Hyperliquid Docs](https://hyperliquid.gitbook.io/hyperliquid-docs/trading/fees), [Dwellir](https://www.dwellir.com/blog/hyperliquid-fees-explained)

**Bybit / OKX / MEXC / dYdX** [weak / marketing]
- Bybit VIP0 (checked against the official page 2026-10-11): spot 10/10 bps; futures 2.0 maker / 5.5 taker bps. Bybit has no automatic rebate — [Kevin Wu Bybit fees](https://kevin-wu.org/en/bybit-trading-fees-en/) [weak]
- OKX maker rebates go to -0.5 bps at top tiers; Bybit reaches 0 maker at "Supreme" VIP — [CoinPerps Bybit vs OKX](https://www.coinperps.com/compares/bybit-vs-okx) [weak]
- MEXC standard: spot 0 maker / 5 bps taker; futures 0 maker / 2 bps taker; "no volume minimum" (official fee page per MEXC, 2026-11-13) — [MEXC Learn](https://www.mexc.com/learn/article/mexc-spot-trading-fees-maker-taker-rates-calculator/1) [marketing]; [BitDegree MEXC](https://www.bitdegree.org/crypto/tutorials/mexc-fees) [weak]
- dYdX v4 base: 2.0 maker / 5.0 taker bps — [hyperliquidguide/guides/fees](https://hyperliquidguide.com/guides/fees) [weak]. The launch incentives paid makers above 0.25% maker volume share — [Chaos Labs](https://chaoslabs.xyz/posts/dydx-v4-launch-incentives). A Market Maker Rebate program DRC passed snapshot — [dYdX forum](https://dydx.forum/t/passed-snapshot-drc-introduce-a-market-maker-rebate-program/42). The current dYdX v4 rebate schedule was not retrieved.
- Bitget and Gate: not researched (tool budget).

### Inferences (turnover math)
- **Binance Spot Maker Tier 1 via the $25M/week path**: $25M per week is about $3.6M per day. That is 357x daily turnover of $10k capital, or 36x daily of $100k. Because the bot quotes at the touch with near-flat inventory, notional turnover is not capital-limited the way a directional book is. But at the measured -1 to -1.5 bps per fill, $25M a week loses about $2.5k-$3.75k a week. Reaching 0 bps does not fix negative markout.
- **Binance 0.05% share path**: total weekly Binance spot maker volume was not found. If it is about $100B a week (unverified), 0.05% is about $50M a week, the same order as the $25M path.
- **Hyperliquid tier 4 (0 maker)**: $500M per 14 days is about $35.7M per day, or 357x daily turnover on $100k. The rebate tier (≥0.5% share, about $385M per 14 days) pays only 0.1 bps, an order of magnitude below the bot's markout loss.
- **Kraken spot 0 maker at $10M per 30 days**: about $333k per day, or 3.3x daily turnover on $100k and 33x on $10k. This is the most reachable 0-maker threshold among the major regulated CEXs. The ramp costs money, though: at $5M+ the maker fee is still 2 bps, and getting to $10M means paying 40→2 bps along the way.
- **Coinbase 0 maker** needs $250M per 30 days. That is out of reach for this capital, and every US tier below it costs ≥3 bps maker, larger than the +2 bps edge at fill.
- **Rebate sizes compared with the bot's loss**: the largest maker rebates found are 0.4-0.8 bps (Binance spot Tier 2-4), 0.3-0.5 bps (Binance futures, Kraken futures), 0.1-0.3 bps (Hyperliquid) and ≤0.4 bps (Coinbase Intl perps). All are smaller than the bot's -1 to -1.5 bps per fill. A rebate does not rescue a strategy with negative markout; only better markout does.

### Gaps
- Binance: whether 0 maker "by enrollment" applies before the 0.05% / $25M qualification is met. The page wording is ambiguous; this needs direct confirmation from the full program document (not fetched).
- Total Binance and Hyperliquid maker volumes needed to convert share thresholds into dollars precisely.
- The full OKX, Bybit MM program and Coinbase International rebate tables (not fetched in budget). Bitget and Gate were not researched.

## Q2. Typical spreads on BTC/ETH majors vs long-tail pairs

### Takeaway
I found no fresh measured number. Structurally, though, Binance BTC/USDT has a 0.01 USDT tick at a price of about $60k, which is about 0.0017 bps per tick. The book is therefore almost always one tick wide, so the quoted spread is effectively zero. Touch-quoting on majors earns essentially no spread; the "+2 bps edge at fill" the bot sees comes from fills happening during moves, and it is then eaten by adverse selection.

### Cited findings
- The Binance BTC/USDT spot page shows a 0.01 price-precision tick, a last price of about 61,788 USDT, and 24h quote volume of about $940M (snapshot) — [Binance BTC/USDT](https://www.binance.com/en/trade/BTC_USDT) [strong for tick size; volume figure snapshot-dependent]
- Kaiko's methodology: average of best ask minus best bid, in bps of mid, over 1-hour windows. It publishes BTC-USDT and ETH-USDT spread charts by exchange — [Kaiko Chartbook 2022-12-19](https://marketing.kaiko.com/hubfs/Kaiko_Weekly_Cryptocurrency_Chartbook_19_12_2022-1.pdf), [Kaiko Chartbook 2023-03-20](https://25446524.fs1.hubspotusercontent-eu1.net/hubfs/25446524/Kaiko_Weekly_Cryptocurrency_Chartbook_20_03_2023-1.pdf). The scraped Kaiko "Cheatsheet for Bid Ask Spreads" page returned no numeric values — [Kaiko](https://www.kaiko.com/resources/a-cheatsheet-for-bid-ask-spreads)
- The Aperiodic Cost Index publishes spread in bps of mid per bar (no numbers captured) — [Aperiodic](https://aperiodic.io/indices/cost)

### Inferences
- Tick / price = 0.01 / 61,788 ≈ 1.6e-7, about 0.0016 bps. A one-tick BTCUSDT spread is far below any fee or markout, so quoting at the touch captures no spread on Binance majors.
- Where spread exceeds adverse selection plus fees, it is most plausibly in less-contested books: long-tail pairs, non-USDT quote pairs, smaller venues, and new listings. These come with inventory or tail risk (see the flash-crash note in Q6). No source quantifying net MM P&L on long-tail pairs was found.

### Gaps
- Current measured bps spreads for BTC/ETH on Coinbase and Kraken, where USD tick sizes may make one tick a larger number of bps, and for small caps. Kaiko numbers sit behind charts and PDFs that were not parsed.
- No empirical study was found that compares spread with adverse selection by pair tier in 2025-2026.

## Q3. DEX: AMM LP returns (LVR) and on-chain order books

### Takeaway
The academic evidence is that passive AMM LPs on majors lose to arbitrageurs. LVR = σ²/8 of pool value per unit time for constant-product pools, and Uniswap v3 LPs in aggregate earned less in fees than they lost to IL. A positive result only appears when the LP is delta-hedged and fees exceed LVR; that is an active strategy, not passive LPing.

### Cited findings
- Milionis, Moallemi, Roughgarden, Zhang, "Automated Market Making and Loss-Versus-Rebalancing" (v1 2022-07-31, v5 2024-05-27): instantaneous LVR for a constant-product pool is σ²/8 of pool value. The study used the Uniswap v2 WETH-USDC pair from Aug 2021 to Jul 2022, with average TVL $209M. The raw (unhedged) LP P&L was -6.20% annualized (st.dev 42.08%, Sharpe -0.15). Delta-hedged LP P&L was +5.0% to +9.75% annualized depending on hedge frequency, and the model's fees-minus-LVR prediction was +8.16% [strong] — [arXiv 2208.06046](https://arxiv.org/html/2208.06046v5)
- Loesch, Hindman, Richardson, Welch, "Impermanent Loss in Uniswap v3" (2021-11-17): across 17 pools (43% of TVL), fees from inception to the cutoff were $199.3M against IL of $260.1M. In aggregate, LPs would have been $60.8M better off holding [strong] — [arXiv 2111.09192](https://arxiv.org/abs/2111.09192)
- Fenbushi's summary: Uniswap v3 LPs on ETH/USDC pools lost roughly $100M+ to LVR [weak] — [Fenbushi 2024-01-20](https://fenbushi.vc/2024/01/20/ending-lps-losing-game-exploring-the-loss-versus-rebalancing-lvr-problem-and-its-solutions/)
- About $1B of LP losses to LVR across AMMs in 2023, a "ballpark" figure attributed to the Bonding Curve Research Group [weak] — [Eco support article](https://eco.com/support/en/articles/12151735-impermanent-loss-explained-and-lvr-the-pro-version)
- Practitioner note: in the 0.3% and 1.0% fee pools, most of the LVR can be recaptured by fees if liquidity is deep enough [weak] — [atise Medium](https://atise.medium.com/liquidity-provider-strategies-for-uniswap-v3-loss-versus-rebalancing-lvr-ee0ffdf1f937)
- On-chain order books: the Hyperliquid matching engine and validators sit in AWS Tokyo. Latency from Tokyo is about 2-3 ms; Europe and North America add about 200 ms (Glassnode probes, via Binance Square) [weak] — [Binance Square](https://www.binance.com/en/square/post/307123585625377)
- Hyperliquid offers paid priority (read/write priority fees) to get orders processed sooner or "jump the maker queue" [weak] — [hyperliquidguide fees index](https://hyperliquidguide.com/guides/fees)

### Inferences
- An AMM LP with $10k-$100k on majors is structurally short gamma to arbitrageurs. It only works on high-fee-tier pools with fees above σ²/8 plus active hedging. Expect returns near zero or negative unhedged.
- For a non-Tokyo operator, Hyperliquid's order book has the same latency problem as a CEX (+~200 ms from EU/US), with base maker fees of 1.5 bps on perps and 4 bps on spot.

### Gaps
- No HLP (Hyperliquid vault) return data was retrieved.
- No 2025-2026 study of small-maker P&L on Hyperliquid or dYdX was found.
- The fraction of Uniswap v3 positions that are unprofitable (the often-cited "~50%" figure from Bancor/Topaze) was not verified this session.

## Q4. Prediction markets (Polymarket)

### Takeaway
Polymarket is the one venue where the payment structure favours small makers. Makers pay 0 fees. There are daily liquidity rewards for resting two-sided quotes near the midpoint, which do not require fills. Maker rebates (a share of taker fees) start at $200k of 30-day maker volume, which is reachable with $10k-$100k. Overall trader P&L is heavily concentrated, but market makers are named as one of the few consistently profitable groups.

### Cited findings
- Liquidity Rewards (official docs): each market sets `rewards_min_size` and `rewards_max_spread`. Order score S(v,s) = ((v−s)/v)²·b, quadratic in distance from the size-adjusted midpoint. Two-sided quotes are favoured: Q_min = max(min(Q_one,Q_two), max(Q_one/c, Q_two/c)) with c = 3.0 when the midpoint is in [0.10, 0.90]. Single-sided quotes score nothing outside that range. The book is sampled each minute (1,440 samples a day) and rewards are paid daily at midnight UTC, minimum $1 [strong] — [Polymarket Docs: Liquidity Rewards](https://docs.polymarket.com/programs/liquidity-rewards)
- Maker rebates: makers pay zero fees. From $200k of 30-day maker-weighted volume they get 3% of the taker fees their fills generate; 7% from $1M; 10% from $4M; 15% from $10M. Combos and fee-free markets (e.g., geopolitics) earn none [weak] — [startpolymarket](https://startpolymarket.com/learn/polymarket-rebates-rewards/), [PolySyncer](https://www.polysyncer.com/blog/polymarket-liquidity-rewards-guide)
- Conflicting source: Dropstab says maker rebates return 20% of taker fees in crypto markets, 25% in most categories and up to 50% in finance, citing the official help article. This may be a different (category-level) program or an older version. Treat it as unresolved [weak] — [Dropstab 2026](https://news.dropstab.com/research/polymarket-how-to-make-money); official [Maker Rebates help](https://help.polymarket.com/en/articles/13364471-maker-rebates-program) (not fetched)
- In 2026 the taker fee is highest near the 50¢ midpoint, and the fees fund maker rebates — [Dropstab](https://news.dropstab.com/research/polymarket-how-to-make-money) [weak]
- Of 2.5M wallets, 84.1% were unprofitable (Apr 2026). A WSJ analysis found 67% of profits going to 0.1% of accounts. An LBS/Yale study of 1.72M accounts found 3.14% are skilled winners, and together with market makers they capture more than 30% of all profits — [Dropstab](https://news.dropstab.com/research/polymarket-how-to-make-money), citing [SSRN 6617059](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=6617059) and [WSJ](https://www.wsj.com/finance/investing/polymarket-kalshi-betting-profits-prediction-markets-eb23ac11) [weak secondary; primaries not fetched]
- A practitioner postmortem says liquidity-reward bots "could make 200–300 USDC per day at peak" (search snippet only; the page body could not be scraped) [weak] — [PolyMaster Medium](https://medium.com/@wanguolin/my-two-week-deep-dive-into-polymarket-liquidity-rewards-a-technical-postmortem-88d3a954a058)
- Polymarket US (the CFTC-regulated arm) runs a separate Liquidity Incentive Program that rewards resting limit orders by proximity and size — [Polymarket US docs](https://docs.polymarket.us/incentives/liquidity) [strong]
- An AWS blog lists Polymarket in the London region (eu-west-2) — [AWS blog](https://aws.amazon.com/blogs/industries/ultra-low-latency-cross-region-crypto-trading-with-avelacom-and-aws/) [strong-ish]

### Inferences
- Here the payout comes from resting quotes, sampled each minute, not from fill edge. A 500 ms requote bot from a home connection is competitive for the reward itself. The risk is event-driven adverse selection: jumps on news or resolution. The fill-side markout problem is the same, but reward income can exceed it in thin markets.
- Short-horizon crypto up/down markets are priced off CEX feeds, so a maker there is picked off by latency arbitrageurs watching Binance. Non-crypto, slow-information markets are the better fit.

### Gaps
- Exact current per-market reward pool sizes, and verified net P&L of a reward-farming bot after adverse selection.
- Resolve the 3-15% vs 20-50% maker rebate discrepancy against the official help page.

## Q5. Latency: does 10-50 ms home latency kill touch-quoting on majors?

### Takeaway
Yes, for major-pair touch quotes. Binance, Bybit-APAC venues, Hyperliquid, Gate, KuCoin and Bitget run in or near AWS Tokyo, where serious participants measure in microseconds to single-digit milliseconds. A home connection (plus about 200 ms if it is in the EU/US and talking to Tokyo) means stale quotes get picked off, which matches the bot's -3 bps 5 s markout.

### Cited findings
- AWS: "Major exchanges operate across Regions: Binance in Tokyo, Bybit in Singapore, Coinbase in the US, and Deribit in London". Firms "optimize every microsecond" between EC2 and matching engines inside a region. Cross-region P99 latencies: Tokyo→Singapore about 66-68 ms; Tokyo→Virginia 136-150 ms; Tokyo→London 140-210 ms [strong] — [AWS Industries blog](https://aws.amazon.com/blogs/industries/ultra-low-latency-cross-region-crypto-trading-with-avelacom-and-aws/)
- Round-trip measurements from the best region (AWS Tokyo): Binance about 23 ms, Gate about 16 ms, KuCoin about 19 ms, Bitget about 24 ms. From the worst region: Binance about 424 ms. Co-locating in the exchange's cloud region cuts a round trip "from roughly 250 ms to roughly 20 ms" [weak; vendor measurements] — [Arbitron server locations](https://arbitron.app/learn/crypto-exchange-server-locations)
- Hyperliquid: about 2-3 ms network latency from Tokyo; about +200 ms from Europe/NA, giving Tokyo traders "roughly 200ms edge" [weak] — [Binance Square, citing Glassnode](https://www.binance.com/en/square/post/307123585625377)
- Binance's Liquidity Program lists "Low Latency Access" as a program benefit — [Binance VIP Portal](https://www.binance.com/en/vip-portal/liquidity-hub) [strong]
- Practitioner framing: "If you can update your fair value estimate faster than your competitors can hit your stale quotes, you survive. If you cannot, you are the one getting picked off." [weak] — [Quant Enthusiasts substack](https://youngandcalculated.substack.com/p/market-making-the-complete-breakdown)

### Inferences
- The "10-50 ms" home figure is probably the RTT to the nearest exchange edge or CDN, not to the matching engine. For Binance from Europe, the engine RTT is likely 200-300 ms. Combined with a 500 ms requote, quotes may be 0.5-1 s stale at the moment of a lead-venue move, which is well beyond what fast takers need.
- Cheap mitigation (not a fix): run in AWS ap-northeast-1 for Binance/Hyperliquid and us-east-1 for Coinbase, cutting tens to hundreds of ms. Queue priority at a one-tick BTC book still goes to faster and larger players.

### Gaps
- No public measurement was found of the order-to-ack latency of top Binance market makers (microsecond-level claims are qualitative).
- Coinbase's and Kraken's exact matching-engine regions (Coinbase is "US", likely us-east-1, per AWS).

## Q6. Credible accounts of small operators making money

### Takeaway
I found no credible, verifiable account of a small independent operator profitably making markets on CEX majors. The evidence points the other way: rebate programs are built for institutional share, LPs lose in aggregate, and profits on Polymarket are concentrated. The only plausible niches named in sources are reward/incentive programs (Polymarket liquidity rewards, exchange-sponsored liquidity mining such as Hummingbot's model) and less-contested markets.

### Cited findings
- Hummingbot's whitepaper on liquidity mining describes paying distributed makers for liquidity via a marketplace. It names adverse selection as a core problem of bilateral MM contracts [marketing/weak] — [Hummingbot liquidity-mining.pdf](https://hummingbot.org/liquidity-mining.pdf)
- An SSRN paper on Hummingbot market-making parameter backtests exists; only an uninformative Scribd mirror was retrieved [weak] — [Scribd mirror of SSRN 5066176](https://www.scribd.com/document/816623225/ssrn-5066176)
- Polymarket: market makers plus 3.14% skilled accounts capture more than 30% of profits; only 0.033% of wallets ever reached $100k profit — [Dropstab](https://news.dropstab.com/research/polymarket-how-to-make-money) [weak]
- Practitioner reports of about $200-300 per day at peak from Polymarket reward bots (snippet only) — [PolyMaster Medium](https://medium.com/@wanguolin/my-two-week-deep-dive-into-polymarket-liquidity-rewards-a-technical-postmortem-88d3a954a058) [weak]
- Long-tail risk: in the October 2025 (approx.) "$19B flash crash", long-tail alts were among the post-crash losers, and many still trade below pre-crash prints. This is a tail risk for any small maker holding alt inventory [weak] — [insights4vc](https://insights4vc.substack.com/p/inside-the-19b-flash-crash)

### Inferences
- The ranking of venues for this operator, most to least plausible:
  1. Polymarket liquidity rewards on slow-information markets.
  2. 0-maker venues (MEXC, Kraken at $10M+, Binance Spot Maker enrollment) on less-contested pairs, with fair value from a faster lead venue and wider-than-touch quotes.
  3. Anything on BTC/ETH majors at the touch on Coinbase or Kraken retail tiers: not viable, because fees (3-50 bps maker) alone exceed the +2 bps edge at fill.
- On Binance BTC/ETH spot at the regular tier (7.5-10 bps maker), the bot's P&L would be around -9 to -11.5 bps per fill, not -1.5, unless its fee model already assumes Spot Maker Program enrollment.

### Gaps
- No verifiable P&L disclosures from small CEX market makers. Forum and Reddit anecdotes were not searched (unreliable).
- Not covered: crypto-native MM program applications for small firms (e.g., token-issuer retainer MM deals), which are a business-development niche, not a quoting edge.
