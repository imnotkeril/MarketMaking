# Quant strategy families beyond market making for a small crypto operator (research notes, 2026-11-28)

Operator context: Rust stack, public WS from Binance/Coinbase/Kraken, TimescaleDB of books/trades, 10-50 ms home latency, retail fee tier (taker ~4-10 bps), $10k-$100k capital. Current MM bot loses to adverse selection.

Evidence tags: [strong] = peer-reviewed or full-text read with tables; [weak] = working paper/thesis/single backtest/abstract-only/secondary summary; [marketing] = exchange/vendor/self-promotional.

## Funding-rate / basis carry (perp funding harvesting, cash-and-carry)

### Takeaway
Carry is the best-documented structural crypto return with real academic backing (Sharpe ~1.8 on BTC even at retail fees, 2020-2024), and it is latency-insensitive, so it fits the operator well. But it has compressed sharply: deviations shrink about 11%/yr, BTC carry fell from 20-40% annualized (early 2024) to roughly 3-5% in 2026, with long negative-funding streaks. Today it is closer to a T-bill-plus trade with exchange and crash risk than a high-alpha strategy.

### Cited Findings
- He, Manela, Ross, von Wachter, "Fundamentals of Perpetual Futures" (arXiv 2212.06888, v5/v6 2024). Hourly Binance perp and spot data, 2020 to 11 Mar 2024, for BTC, ETH, BNB, DOGE, ADA. Mean absolute deviation of the perp from its no-arbitrage price is 57-88%/yr (BTC 57%, ETH 63%). [strong, full-text read] — [arXiv HTML v5](https://arxiv.org/html/2212.06888v5)
- Same paper: the arbitrage strategy under a retail-like "high" fee tier (6.75 bps spot, 1.44 bps futures) has these results. [strong] — [arXiv HTML v5](https://arxiv.org/html/2212.06888v5)
  - BTC: Sharpe 1.80, 6.38%/yr excess, max drawdown -4.43%
  - ETH: Sharpe 2.55, 9.59%/yr
  - BNB: Sharpe 4.84, 18.41%/yr
  - DOGE: Sharpe 3.58, 23.31%/yr, max drawdown -8.56%
  - ADA: Sharpe 2.68, 12.03%/yr
  - With no fees (MM tier), BTC reaches Sharpe 3.53 and 13.70%/yr. Annualized volatility is about 3.5-6.5%.
- Same paper: deviations shrink by about 11%/yr on average (more than 44% cumulative over the sample). After 2022, spreads became smaller and less volatile and moved into a negative region. The BTC retail-cost Sharpe was 0.70 in 2022, while early 2024 was very high (11.5 through March, a short window). Most of the return comes from price convergence. Funding payments contribute less, and their role shrinks over time. [strong] — [arXiv HTML v5](https://arxiv.org/html/2212.06888v5)
- Same paper: past 120-day returns predict the deviation, consistent with demand from extrapolative, leverage-seeking traders. The abstract says "Sharpe ratio is 1.8 under high trading costs typical of retail investors, and up to 3.5 for highly-active market makers". [strong] — [arXiv abstract](https://arxiv.org/abs/2212.06888)
- Schmeling, Schrimpf, Todorov, "Crypto carry" (BIS WP 1087, Apr 2023, rev. Oct 2025; Management Science). Carry averages above 10% p.a. and can reach 40-60% p.a. It is driven by convenience yield from trend-chasing small investors and by limited arbitrage capital (regulatory and margin frictions). Interest-rate differentials explain little. High carry predicts future price crashes, and crash-insurance prices rise with carry. [strong, abstract/summary level] — [BIS WP 1087](https://www.bis.org/publ/work1087.htm); [Management Science](https://pubsonline.informs.org/doi/fpi/10.1287/mnsc.2024.05069)
- BitMEX's 9-year XBTUSD funding analysis (May 2016 to May 2025) claims an 873% annualized funding-arb backtest with "no losing years". The figure is inflated because funding is paid in BTC and BTC appreciated; the report's own USDT-denominated equivalent is far smaller (~$800k vs ~$8M on $100k). It reports that the frequency of extreme funding events has dropped by 90% from the historical peak. [marketing; directionally useful on decay] — [BitMEX Q2 2025 report (search summary; page now 404)](https://blog.bitmex.com/2025q2-derivatives-report)
- BitMEX Q3 2025: the funding formula's interest component anchors rates around 0.01%/8h, about 10.95% annualized, in the positive baseline regime. [marketing/mechanical fact] — [BitMEX Q3 2025](https://www.bitmex.com/blog/2025q3-derivatives-report)
- Secondary sources say BTC perp funding and the 30-day annualized basis fell from 20-40% in early 2024 to about 3-5% in 2026, near or below 3-month T-bill yields. Another puts the basis at about 10% by mid-2025. These sources were not reconciled with primary data. [weak] — [Blockworks](https://blockworks.co/news/yen-pressures); [Advisor Perspectives Jan 2026](https://api.advisorperspectives.com/articles/2026/01/22/wall-street-pulls-back-bitcoin-trade); [BIT knowledge hub](https://www.bit.com/knowledge-hub/basis-trade)
- K33 (via The Block, 15 Apr 2026): the 30-day average BTC funding rate was negative for 46 consecutive days. Prior longer streaks were Mar-May 2020 (63 days) and Jun-Aug 2021 (49 days). BTC's ATH was about $126k on 6 Oct 2025, with a low near $60k on 6 Feb 2026. [weak-to-strong: reputable research desk, secondary report] — [The Block](https://www.theblock.co/news/markets/2026-04-15-bitcoin-breakout-odds-rise-negative-funding-streak-mirrors-bottoming-regimes-k33-397531)
  - Another search snippet reported a 66-day streak. It was not reconciled with the 46-day figure.
- Ethena: USDe yield came from funding (30%+ at peak), and supply reached about $15B by Oct 2025. As basis collapsed, about 92% of reserves moved into stablecoins and lending. In Apr 2026 Ethena proposed equity and commodity basis trades. Equity perps had about 11% volume-weighted funding in 2026 versus about 3% for the top-10 crypto assets. This is a sign that large delta-neutral capital compresses crypto funding. [weak, secondary press] — [Blockworks Breakdown](https://blockworks.com/newsletter/the-breakdown/issue/post_999b16ee-0fe0-4631-a1d0-2aa15a1d18a7); [search summary of Sygnum/press](https://fxnx.com/en/analysis/sygnum-sees-crypto-basis-returns-possibly-overtaking-t-bill-yields-after-funding-rates-1bd5b64f)
- Practitioner reports on risks:
  - Funding sign flips turn the edge into a cost.
  - Short holds lose money because fees exceed funding. The trade pays only with long holds in sustained high-rate regimes.
  - Bear markets remove the opportunity.
  - [weak, blogs] — [Ruby's Quant Journal](https://buttondown.com/askrubyai/archive/welcome-to-rubys-quant-lab-the-funding-rate-trap/); [delta-neutral bot write-up](https://jyotirmoy17.github.io/post-crypto-bot.html); [Kraken Learn](https://www.kraken.com/gb/learn/futures-trading-funding-rate-arbitrage)

### Inferences
- Carry is the most "retail-compatible" family. Latency of 10-50 ms is irrelevant at hourly or daily rebalance, and the paper's retail fee assumption roughly matches the operator's tier.
- Edge is regime-dependent. It is large in bull/leverage phases (2021, early 2024, late 2024) and near zero or negative in 2022 and H1 2026. Expected forward return on majors is probably T-bill-like (~3-5%) plus a spike option. Alt perps and new venues (Hyperliquid, new listings) carry higher funding but also higher tail risk.
- A dynamic version is better than always-on harvesting. Enter only when expected funding over the holding period exceeds the round-trip cost (spot + perp, both legs, entry + exit, about 2×(6.75+1.44) ≈ 16 bps at the paper's tiers). This is the paper's no-arbitrage bound approach.
- The key risks are exchange/counterparty failure (FTX-type), auto-deleveraging, crash risk correlated with high carry (BIS), margin calls on the short leg during spikes, and sign flips.
- The operator's recorded Binance data plus public funding history is enough to replicate the He et al. backtest locally as a first validation step.

### Gaps
- No independent primary dataset of 2025-2026 annualized funding by venue was retrieved. The 3-5% vs ~10% figures come from secondary sources and conflict.
- Dated-futures cash-and-carry (CME/Deribit quarterly basis) levels for 2025-2026 were not retrieved from primary sources.
- No realized (non-backtest) retail track record of funding harvesting was found.

## Cross-exchange arbitrage (spot-spot, spot-perp, triangular)

### Takeaway
Within-country CEX-CEX price deviations on majors have been "nearly nonexistent" since April 2018 per peer-reviewed work. Large Makarov-Schoar spreads were mostly cross-border and capital-control driven (Korea/Japan premia). At 10-50 ms home latency and retail fees, spot-spot arbitrage on majors is essentially dead. The surviving retail forms are slow spot-perp basis (carry, above) and possibly illiquid-alt/triangular niches, with no hard evidence for the latter.

### Cited Findings
- Makarov and Schoar (JFE 2020) documented large, recurrent arbitrage opportunities. These were much larger across countries than within countries, pointing to capital controls. Transaction costs and exchange hack risk do not explain them. Spreads open during large BTC appreciations. Sample period: 2017-2018. [strong] — [JFE via RePEc](https://econpapers.repec.org/RePEc:eee:jfinec:v:135:y:2020:i:2:p:293-319); [Harvard Law forum summary](https://corpgov.law.harvard.edu/2019/09/21/trading-and-arbitrage-in-cryptocurrency-markets)
- Crépellière, Pelster, Zeisberger, "Arbitrage in the Market for Cryptocurrencies" (J. Financial Markets 2023): the magnitude of deviations "decreased greatly from April 2018 onward". It is "hardly possible to exploit existing price differences since then". The reduction correlates with informed trading. [strong, abstract-level] — [UZH](https://www.zora.uzh.ch/entities/publication/c648b316-a166-470f-a062-a04d0f0c4ef8); [Paderborn WP](https://wiwi.uni-paderborn.de/fileadmin-wiwi/cetar/TAF_Working_Paper_Series/TAF_WP_067_CrepellierePelsterZeisberger2022_rev.pdf); [Decrypt summary](https://decrypt.co/245963/professor-coin-free-lunch-cryptocurrency-markets)
- Other work (Shynkevich 2023; Cardiff 2025 Finance Research Letters paper on BTC arbitrage and exchange default risk) also finds that arbitrage opportunities fell substantially after 2018. Residual spreads relate to exchange default risk. [strong-ish, abstract-level] — [Cardiff FRL 2025 PDF](https://orca.cardiff.ac.uk/173664/1/1-s2.0-S154461232401393X-main.pdf); [IDEAS](https://ideas.repec.org/a/eee/finlet/v71y2025ics154461232401393x.html)
- Practitioner guides say:
  - Retail discretionary arbitrage in liquid majors has "effectively zero edge after fees".
  - Withdrawal and network fees, transfer delays and capital fragmentation across venues kill small accounts.
  - Realistic non-HFT forms are triangular (within one exchange) or spot-perp funding arbitrage.
  - [weak/marketing] — [Volity "Honest Math"](https://volity.io/crypto/crypto-arbitrage-trading/); [Blockworks "What happened to arbitrage"](https://blockworks.co/news/what-happened-to-arbitrage-trading-in-crypto)

### Inferences
- The operator's MM adverse-selection problem is the same problem here. Latency-sensitive cross-venue price gaps are captured by co-located firms first, so the operator would be the slow leg.
- Using cross-venue data as a signal (lead-lag, already tried as S3-E03) is more plausible than as arbitrage. Even so, the operator's own backtest showed it did not clear 0.3 bps.
- Spread opportunities tied to exchange default risk are compensation for risk, not free money.

### Gaps
- No 2023-2026 quantitative study of intra-exchange triangular arbitrage profitability at retail fees was found.
- Makarov-Schoar has no post-2020 replication on Binance/Coinbase/Kraken specifically.

## Statistical arbitrage / pairs, cross-sectional momentum/reversal, time-series trend, intraday mean reversion

### Takeaway
Cross-sectional momentum was very strong in 2014-2018 (about 3%/week long-short, Liu-Tsyvinski-Wu) and is concentrated in larger coins. Post-2020 evidence is mixed: some working papers say factors still price returns, while others find strong regime instability. Crypto pairs/cointegration results are weak and cost-sensitive (OOS per-pair Sharpe ~0.7, 2021-2024). Trend following on BTC has many attractive short-window backtests but contested out-of-sample evidence. These are low-frequency strategies, so latency is irrelevant and fees matter mainly through turnover.

### Cited Findings
- Liu, Tsyvinski, Wu, "Common Risk Factors in Cryptocurrency" (J. Finance 2022; NBER w25882). Sample: coins above $1M market cap, 2014-2018. [strong] — [NBER](https://www.nber.org/papers/w25882.pdf); [Alpha Architect summary](https://alphaarchitect.com/2022/06/factors-investing-in-cryptocurrency)
  - Long-short momentum earns about 3%/week excess: 2.7% (1-week), 3.3% (2-week), 4.1% (3-week), 2.5% (4-week lookbacks).
  - Momentum is significant for above-median-size coins (4.2%/week) and insignificant for small coins (0.6%/week).
  - A three-factor model (market, size CSMB, momentum CMOM) prices the cross-section.
- Liu-Tsyvinski, "Risks and Returns of Cryptocurrency" (RFS 2021; NBER w24877): crypto returns are driven by crypto-specific factors (momentum, investor attention), not by equity, currency or commodity factors. [strong, not re-read here] — [NBER w24877](https://www.nber.org/system/files/working_papers/w24877/w24877.pdf)
- "Cryptocurrency as an Investable Asset Class: Coming of Age" (arXiv 2510.14435, 2025): size, momentum and value predictors remain robust in the post-2020 subsample. [weak, working paper] — [arXiv 2510.14435](https://arxiv.org/pdf/2510.14435)
- Aalborg 2026 master's thesis: momentum premia vary significantly across regimes, reflecting structural instability. [weak, thesis] — [AAU thesis](https://projekter.aau.dk/projekter/files/839386480/master_thesis_final2026.pdf)
- Fieberg et al. (JFQA 2024/2025), CTREND crypto trend factor: aggregates 28 technical signals over more than 3,000 coins (2015-2022). It reports that the factor is significant beyond existing factors. [strong, abstract-level] — [Cambridge JFQA](https://www.cambridge.org/core/services/aop-cambridge-core/content/view/S0022109024000747)
- Trend following on BTC:
  - An arXiv study through 2020 found "no predictable and attractive Sharpe ratios" out of sample with 1-year training. [weak-moderate] — [arXiv 2009.12155](https://arxiv.org/pdf/2009.12155v1.pdf)
  - A 2025 SMA-50 study over 2024 only reports Sharpe 2.51. This is a one-year bull sample. [weak] — [UII journal](https://journal.uii.ac.id/ENTHUSIASTIC/article/download/39963/19870/168730)
  - AdaptiveTrend (arXiv 2602.11708, 2026): Sharpe 2.41 and max drawdown -12.7% on 150+ pairs over 2022-2024. [weak, single preprint backtest] — [arXiv 2602.11708](https://arxiv.org/html/2602.11708v1)
  - Monash: shorter lookbacks give a high Sharpe, but transaction costs from rebalancing erode profits. [weak] — [Monash MCFS](https://www.monash.edu/business/mcfs/our-research/all-projects/investment-strategy/trend-following-strategies-for-crypto-investors)
  - A Zenodo preprint on time-series momentum before and after the spot BTC ETF launch (Jan 2024) argues that TSMOM adds most value in regime-switching conditions after institutional entry. Its Sharpe was not verified. [weak] — [Zenodo](https://zenodo.org/records/19671502)
- Pairs/cointegration:
  - Danilo, Jamhamed, Martin (Quantitative Finance 2026), Aug 2021 to Jan 2024: found 229 cointegrated pairs. The best strategy's average OOS Sharpe per pair is 0.69. Whether that is net of costs was not confirmed. [strong venue, details unverified] — [RePEc](https://econpapers.repec.org/RePEc:taf:quantf:v:26:y:2026:i:5:p:799-821)
  - Fil and Kristoufek (IEEE Access 2020), 26 Binance coins: underperform benchmarks, and results are sensitive to parameters, transaction costs and execution windows. [strong] — [DOAJ](https://doaj.org/article/8fbfa5ffeaae44a5a4c635f23f5ca05c)
  - Tadi and Kortchemski (arXiv 2109.10662) criticize prior crypto pairs studies for ignoring costs and for selection bias. [weak-moderate] — [arXiv](https://arxiv.org/abs/2109.10662)
- Robot Wealth (Jun 2025) claims a contrarian "retail flow" factor that works better on large caps, with "exceptional" Sharpe and no OOS numbers. Its general view is that durable independent-trader edges "tend to look unattractive". [marketing] — [Robot Wealth](https://robotwealth.com/a-cheat-code-for-crypto/)

### Inferences
- Cross-sectional momentum/trend on a top-30 to top-100 liquid universe, rebalanced daily or weekly via perps, is the most plausible directional family. It has academic grounding, low turnover, and is latency-insensitive. Expect far less than the 2014-2018 3%/week. Realistic post-2021 Sharpe is likely below 1 after costs (inference, not measured), with large regime drawdowns.
- Pairs/cointegration in crypto has weak OOS evidence and frequent cointegration breaks. It is low priority.
- Trend on BTC alone works as a risk overlay (cuts drawdowns) rather than standalone alpha. The headline Sharpe of 2+ numbers come from short windows.

### Gaps
- No rigorous post-2021 OOS decay test of CMOM specifically was found.
- Intraday mean reversion in crypto (e.g., hourly reversal) was not covered by retrieved sources. No citable numbers.
- No retrieved study reports net-of-fee Sharpe for crypto cross-sectional momentum at retail tier after 2021.

## ML on order flow / short-horizon prediction

### Takeaway
Papers report 70-78% directional accuracy for BTC mid-price moves over seconds. The best recent work (Briola-Bartolucci-Aste) shows that high forecast accuracy does not translate into actionable trades once you require a correct executed transaction. At retail taker fees of 4-10 bps against a typical sub-bp to few-bp move over seconds on BTC, short-horizon LOB prediction does not survive as a taker strategy. This is the same economics that defeats the operator's MM.

### Cited Findings
- Jha et al. (arXiv 2010.01241): temporal CNN on BTC LOB, 71% walk-forward accuracy at a 2-second horizon. Reports accuracy only, not net PnL. [weak] — [arXiv 2010.01241](https://arxiv.org/pdf/2010.01241v1.pdf)
- arXiv 2003.00803: 78% accuracy on binary BTC-USD mid-price moves on a live exchange. It proposes using the transaction fee as the signal threshold, the only cost-aware design found. [weak] — [arXiv 2003.00803](https://arxiv.org/pdf/2003.00803v1.pdf)
- Briola, Bartolucci, Aste, "Deep limit order book forecasting: a microstructural guide" (Quantitative Finance 2025; arXiv 2403.09267). Standard ML metrics do not assess LOB forecast quality adequately, and high forecasting power does not necessarily correspond to actionable trading signals. They propose a metric based on the probability of executing a correct transaction. Data: NASDAQ stocks. [strong] — [arXiv 2403.09267](https://arxiv.org/abs/2403.09267v1); [PMC](https://www.ncbi.nlm.nih.gov/pmc/articles/PMC12315853/)
- Wang (arXiv 2506.05764, 2025), crypto LOB: "better inputs matter more than stacking another hidden layer". Feature engineering beats deeper models. [weak] — [arXiv 2506.05764](https://arxiv.org/pdf/2506.05764)
- DeepLOB (Zhang, Zohren, Roberts) is the reference architecture. It was not re-read here; the critiques above apply to it.

### Inferences
- Break-even for a taker round trip at 2×5 bps is about 10 bps. Seconds-horizon BTC moves are mostly smaller than that, so accuracy around 70% on tiny moves does not pay. A model must predict moves larger than the fees (minutes to hours horizon), and at those horizons predictability drops.
- The operator's best use of LOB/flow ML is as a filter for other strategies: when to pull quotes (adverse selection guard) or when to enter carry/momentum trades with maker orders. It is not a standalone taker alpha.

### Gaps
- No crypto LOB-ML paper reporting net-of-retail-fee live PnL was found.

## Validation methodology (formulas/thresholds for a small operator)

### Takeaway
Use a fixed protocol:
1. Pre-register a trial count.
2. Run walk-forward or combinatorial purged CV with an embargo.
3. Model costs at your real fee tier plus slippage.
4. Compute the Deflated Sharpe Ratio against the number of trials.
5. Require t > 3 (Harvey-Liu-Zhu) or DSR > 0.95.
6. Paper-trade for at least MinTRL before going live.

### Cited Findings
- Harvey, Liu, Zhu, "...and the Cross-Section of Expected Returns" (RFS 2016): because so many factors have been tested, a new factor needs t > 3.0 rather than 2.0. Most claimed findings in financial economics are likely false. Harvey and Sancetta reiterate a cutoff of "at least 3.0". [strong] — [NBER w20592](https://nber.org/papers/w20592); [SSRN](https://papers.ssrn.com/abstract=2513152); [NBER w34898](https://www.nber.org/system/files/working_papers/w34898/w34898.pdf)
- Bailey and López de Prado, "The Deflated Sharpe Ratio" (J. Portfolio Mgmt 2014): corrects for selection bias under multiple testing and for non-normal returns. [strong] — [SSRN 2460551](https://papers.ssrn.com/abstract=2460551)
- The standard formulas from that paper are below. They were reproduced from the known published form; the full text was not re-fetched in this session.
  - Probabilistic Sharpe Ratio: PSR(SR*) = Φ( (SR̂ − SR*)·√(T−1) / √(1 − γ₃·SR̂ + ((γ₄−1)/4)·SR̂²) )
    - SR̂ is the per-period (not annualized) Sharpe, T is the number of observations, γ₃ is skew, γ₄ is kurtosis (3 for normal).
  - DSR = PSR(SR₀), where SR₀ = √V[{SR̂ₙ}] · ( (1−γ)·Φ⁻¹(1 − 1/N) + γ·Φ⁻¹(1 − 1/(N·e)) )
    - γ ≈ 0.5772 is the Euler-Mascheroni constant, N is the number of independent trials, V is the variance of Sharpe across trials.
    - Accept if DSR > 0.95.
  - Minimum Track Record Length: MinTRL = 1 + (1 − γ₃·SR̂ + ((γ₄−1)/4)·SR̂²) · ( z_α / (SR̂ − SR*) )², with z_0.05 ≈ 1.645.
- Minimum Backtest Length approximation: MinBTL ≈ 2·ln(N) / E[max SR]² (years). The companion paper says that with 5 years of daily data, no more than about 45 strategy variations should be tried before an in-sample Sharpe of 1 is expected by chance. [strong origin, secondary summary] — [search summary of Bailey et al. / risk.net](https://www.risk.net/journal-risk/2223785/sharpe-ratio-efficient-frontier); [arXiv 2101.07217 applying these to FX](https://arxiv.org/pdf/2101.07217)
- The Probability of Backtest Overfitting (PBO, via combinatorially symmetric CV) and combinatorial purged CV (López de Prado, *Advances in Financial Machine Learning*) are the standard tools. Formulas were not retrieved this session. [gap noted]
- Transaction cost modelling: He et al. use explicit fee tiers (retail 6.75 bps spot / 1.44 bps futures) plus Kaiko order-book depth for indirect costs. Results vary strongly by tier: BTC Sharpe 1.80 at high cost, 2.16 medium, 2.20 low, 3.53 no-fee. [strong] — [arXiv HTML v5](https://arxiv.org/html/2212.06888v5)

### Inferences
Practical thresholds for this operator (my synthesis):
- Log every config tried; N is the count of configs tried.
- Compute DSR with that N; reject below 0.95.
- Demand a t-stat of mean return above 3. For daily returns, t ≈ SR_annual·√years, so SR 1.0 needs about 9 years and SR 2.0 about 2.25 years of data to reach t = 3.
- Purge and embargo at least the holding horizon between train and test folds.
- Cost model: maker/taker per leg, funding, borrow, slippage from recorded book depth at the operator's actual size, and a latency haircut (fill at the next-tick price).
- Paper-trade until MinTRL elapses. For SR 1.5 annual vs SR* = 0 at 95%, roughly 1.2-1.5 years of daily data, depending on skew and kurtosis.
- The operator's existing "0.3 bps bar" practice is consistent with this approach.

### Gaps
- PBO/CSCV formulas and exact embargo recommendations were not retrieved.
- The DSR formula text was not verified against a fetched full-text copy; the escholarship PDF fetch returned a different document.

## Capacity and decay of crypto anomalies (post-2021)

### Takeaway
Decay is clearly documented for arbitrage-type edges: cross-exchange spreads since 2018, perp-spot deviations about -11%/yr, and extreme funding events down 90%. Factor edges (momentum/size) show regime instability but are not clearly gone. Capacity is not the binding constraint at $10k-$100k. Fees, regime and counterparty risk are.

### Cited Findings
- Perp deviations shrink about 11%/yr, smaller and negative after 2022. [strong] — [He et al.](https://arxiv.org/html/2212.06888v5)
- Cross-exchange arbitrage nearly nonexistent since Apr 2018. [strong] — [Crépellière et al.](https://www.zora.uzh.ch/entities/publication/c648b316-a166-470f-a062-a04d0f0c4ef8)
- Extreme funding events down 90% from the historical peak. [marketing] — [BitMEX Q2 2025 (search summary)](https://blog.bitmex.com/2025q2-derivatives-report)
- Large delta-neutral capital (Ethena USDe about $15B) coincided with funding compression to about 3% for the top-10 crypto assets in 2026; Ethena itself diversified away. [weak] — [Blockworks](https://blockworks.com/newsletter/the-breakdown/issue/post_999b16ee-0fe0-4631-a1d0-2aa15a1d18a7)
- Crypto carry persists partly because arbitrage capital is limited by regulatory and margin frictions (BIS), so institutional entry (ETFs, Ethena) compresses it. [strong] — [BIS WP 1087](https://www.bis.org/publ/work1087.htm)
- Momentum: robust post-2020 per one working paper [weak] — [arXiv 2510.14435](https://arxiv.org/pdf/2510.14435); regime-unstable per a 2026 thesis [weak] — [AAU](https://projekter.aau.dk/projekter/files/839386480/master_thesis_final2026.pdf)

### Inferences
- The pattern is that edges with a clear structural payer (leveraged retail longs paying funding) persist but compress with arbitrage capital. Pure-speed edges vanish. Statistical patterns are regime-dependent.

### Gaps
- No systematic meta-study of crypto anomaly decay post-2021 (analogous to McLean-Pontiff for equities) was found.

## Practitioner consensus on what retail quants actually make money with

### Takeaway
There is no reliable public evidence that retail crypto quants consistently profit. The recurring credible answers are slow, structural, fee-aware strategies: funding/basis carry in high-funding regimes, held long; low-turnover trend/momentum on liquid perps; and niche venues or listings. Speed arbitrage and short-horizon taker ML are widely described as unprofitable at retail tier. Most "$X/day" claims are vendor marketing.

### Cited Findings
- Retail funding arbitrage faces "low returns and high learning costs". The retail-institution gap is technology, cost and risk control. [weak, exchange community posts] — [Gate post](https://www.gate.com/post/status/21031764); [KuCoin post](https://www.kucoin.com/square/post/content_6a3c4263d2665d000792dbc1)
- A builder of a delta-neutral bot reports that short holds lose to fees and long holds in high-rate regimes are where money is made. [weak, single anecdote] — [jyotirmoy17 blog](https://jyotirmoy17.github.io/post-crypto-bot.html)
- A blogger's 30-day funding backtest gave 14 trades, a 57.1% win rate and +0.12%/trade with maker orders. The sample is far too small. [weak] — [Ruby's Quant Journal](https://buttondown.com/askrubyai/archive/welcome-to-rubys-quant-lab-the-funding-rate-trap/)
- Robot Wealth says durable edges for independent traders tend to look unattractive. [weak/marketing; credible practitioner] — [Robot Wealth](https://robotwealth.com); [IBKR interview](https://www.interactivebrokers.com/campus/ibkr-quant-news/a-conversation-with-robot-wealth-part-three-ideas-and-edges-rules-based-and-collaborative-systematic-trading/)
- Up-to-200%-APR funding arbitrage "finder" tools and "bot that actually makes money" posts. [marketing] — [IndieHackers](https://www.indiehackers.com/post/i-built-a-tool-that-finds-funding-arbitrage-opportunities-in-real-time-up-to-200-apr-21494f9ff7); [dev.to](https://dev.to/edward_berg_49b842f7dac9e/how-to-set-up-a-crypto-trading-bot-that-actually-makes-money-in-2026-realistic-5-30-annual-4bdn)
- Coinbase Institutional published a systematic perp-futures strategy note. Content not read. [marketing/institutional] — [Coinbase](https://www.coinbase.com/institutional/research-insights/research/trading-insights/perpetual-futures-trading-strategy)

### Inferences
Ranking for this operator (synthesis):
1. Dynamic funding/basis carry on Binance perps vs spot, entered only above the cost bound. Replicate He et al. on the operator's own data.
2. Cross-sectional momentum/trend on liquid perps at daily/weekly rebalance with maker execution.
3. Use the existing LOB/flow infrastructure as an execution and timing layer (maker entries, toxicity filter) for 1 and 2.
4. Deprioritize spot-spot/cross-exchange arbitrage and short-horizon taker ML.

### Gaps
- r/algotrading, QuantNet, Wilmott and Elite Trader threads did not surface in search results, so no forum-sourced realized-PnL evidence was collected.
- No audited retail track records were found.
