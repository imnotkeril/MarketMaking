# Quant-trading podcasts and talks for a small independent crypto quant operator

Scope: podcasts and talks (audio/YouTube) relevant to a $10k-$100k crypto operator on retail fees with ~tens of ms home latency, whose BTC/ETH market maker loses ~1-1.5 bps per fill to adverse selection. Content comes from episode pages, chapter lists, show notes and third-party summaries (Podwise, Papers With Backtest). I did not listen to or watch anything. Research date 2026-11-28.

Rating legend: [strong] = primary practitioner content with concrete, checkable detail; [weak] = page has only title, description or chapters, or the takeaways come from a third-party summary; [marketing] = promotional or unverifiable "returns" claims.

## Episode index (quick reference)

| # | Title | Guest | Date | Link | Rating |
|---|---|---|---|---|---|
| 1 | Jeff Yan - High Frequency Crypto Market Making & the Hyperliquid Exchange (FwM S6E2) | Jeff Yan (Chameleon Trading, ex-HRT; Hyperliquid founder) | 2023-05-08 | https://podwise.ai/episodes/1269492 ; https://open.spotify.com/episode/4SQVVAFF1ylRo4jcqj7xto ; https://www.youtube.com/watch?v=HqCksxcX49w | [strong] (via Podwise summary) |
| 2 | John Gu - Crypto Market Making & The Cold Start Problem (FwM S7E30) | John Gu (Caladan founder; ex-AlphaSimplex, Citadel, Tower) | 2026-05-11 | https://www.flirtingwithmodels.com/episodes/BC4DCW1fPMh | [strong] |
| 3 | LightSpringFox - Crypto Market Making (FwM S5E2) | Anonymous quant at MGNR (crypto MM) | 2022-06-05 | https://www.youtube.com/watch?v=17AIvA6R7JY | [weak] (chapters only) |
| 4 | 313 · Doug Colkitt - When Crypto Markets Break: Liquidations, Leverage, and Markets Under Stress (Chat With Traders) | Doug Colkitt (ex-Citadel HFT; Ambient Finance) | 2025-12-16 | https://chatwithtraders.com/episode/313-doug-colkitt | [strong] for topic list, [weak] for detail |
| 5 | 263 · Andres Granger - Making it in South Korea & Exploiting Market Inefficiencies in Crypto (CWT) | Andres Granger | date not captured | https://chatwithtraders.com/episode/263-andres-granger-making-it-in-south-korea-exploiting-market-inefficiencies-in-crypto | [weak] (title only) |
| 6 | 319 · Sam Gaer - From the Copper Pits to Crypto Derivatives: How Trading Edge Evolves (CWT) | Sam Gaer | date not captured | linked from the CWT 313 page | [weak] (title only) |
| 7 | 285 · Greg Magadini - Cashing in Through Exploiting Volatility (CWT) | Greg Magadini | date not captured | linked from the CWT 313 page | [weak] (title only) |
| 8 | The 7 Reasons Most Machine Learning Funds Fail (QuantCon 2018) | Marcos Lopez de Prado | 2018 (paper SSRN 3031282, 2017) | https://www.youtube.com/watch?v=BRUlSm4gdQ4 ; https://papers.ssrn.com/sol3/papers.cfm?abstract_id=3031282 | [strong] |
| 9 | Lopez de Prado lecture series "Advances in Financial ML" 1-10 | Marcos Lopez de Prado | 2018 | https://quantresearch.org/Lectures.htm | [strong] |
| 10 | SI217: Finding the Optimal Trend Following Allocation (Top Traders Unplugged, Systematic Investor) | Rob Carver | 2022-11-06 | https://www.toptradersunplugged.com/captivate-podcast/si217-finding-the-optimal-trend-following-allocation-ft-rob-carver/ | [weak] (description only) |
| 11 | SI335: Trend Following or Mean Reversion: What Works Best When? | Rob Carver | not captured | https://open.spotify.com/episode/6vuvCwbgh1nmlxlp8PGNd9 | [weak] |
| 12 | SI278: Trend Following Risk Premium... is it there & could it go away? | Rob Carver | not captured (~2024) | https://podcasts.apple.com/gb/podcast/si278-trend-following-risk-premium-is-it-there-could/id888420325?i=1000641510965 | [weak] |
| 13 | Rob Carver blog: Diversification and small account size | Rob Carver | 2016-03 | https://qoppac.blogspot.com/2016/03/diversification-and-small-account-size.html | [weak] (not fetched; snippet only) |
| 14 | Edge for Retail Options Traders (The Outlier Podcast Ep 51) | Euan Sinclair | 2023-11-02 | https://open.spotify.com/episode/2HzA3jR6ae8QDTa1gzik49 | [weak] (not fetched) |
| 15 | The Truth About What Actually Works | Euan Sinclair | not captured | https://www.youtube.com/watch?v=Rzae3gyhpwc | [weak] (not fetched) |
| 16 | 0DTE The Trap? (The Sharpe Two Podcast EP 1) | Euan Sinclair | not captured | https://music.youtube.com/podcast/EVQCpttDkqA | [weak] |
| 17 | Sam Bankman-Fried and Matt Levine on How to Make Money in Crypto (Odd Lots) | SBF, Matt Levine | 2022 | https://omny.fm/shows/odd-lots/sam-bankman-fried-and-matt-levine-on-how-to-make-m | [weak]; historical only (FTX collapsed Nov 2022) |
| 18 | Austin King (Nomina) on Funding Rate Arbitrage, Being Delta Neutral, Perp DEXs | Austin King | not captured | https://m.youtube.com/watch?v=H4X0mS5OOfc | [weak]; possibly [marketing] (founder talking up own product) |
| 19 | Odds on Open (podcast; episode on delta-neutral perp funding-rate arbitrage) | not captured | not captured | https://podcasts.apple.com/us/podcast/odds-on-open/id1802640849 | [weak] |
| 20 | Other recent FwM episodes on crypto venues: Vladimir Novakovski (Lighter DEX), Edward Yu (Variational), Annanay Kapila (QFEX 24/7 perps), Lucas Schuermann (S7E34, 2026-09-14) | various | 2025-2026 | https://feeds.captivate.fm/flirting-with-models/ ; https://www.flirtingwithmodels.com/episodes/zFG4ybMGoY9 | [weak] (feed descriptions only) |

---

## Which strategy families do practitioners say are realistic for small operators in crypto (funding/basis carry, cross-exchange arb, stat-arb, trend, cross-sectional momentum, mean reversion, ML on order flow, liquidation/event, DEX MEV)? Edge, capacity, decay, risks.

### Takeaway
The practitioner podcasts I found are dominated by market making and market structure. They say plainly that HFT market making on major venues runs on infrastructure, and that being slow even rarely wipes out the P&L. They also say an independent's realistic niches are smaller venues with API quirks or slower, non-latency strategies. I found no podcast with checked, current numbers on funding/basis carry, stat-arb or trend edges in crypto. Carry content in my results is mostly retail or promotional material.

### Cited Findings
**Market making / HFT (the user's current strategy)**
- Jeff Yan (built Chameleon Trading, a large crypto MM firm, after HRT): latency matters in a nonlinear way. Being slow even 1% of the time can lose more than the other 99% earns. Infrastructure and keeping up with the data feed are essential. — [Podwise summary of FwM S6E2](https://podwise.ai/episodes/1269492)
- Yan: toxic flow comes from sophisticated takers who exploit maker strategies built to capture retail flow. As liquidity grows, more of these takers show up, spreads shrink and makers lose money. The effect is stronger in less liquid assets. Makers respond reactively (shut a strategy off right after losses) or proactively (models that predict manipulation). — [Podwise, FwM S6E2](https://podwise.ai/episodes/1269492)
- Yan's advice to newcomers offers two viable paths: (a) make markets on Binance and compete on alpha, or (b) pick a smaller, lesser-known exchange and learn its infrastructure quirks. Avoid the highly competitive "middle exchanges". An independent's edge comes from undocumented API quirks and weak venue infrastructure, more than from better algorithms. — [Podwise, FwM S6E2](https://podwise.ai/episodes/1269492)
- Yan: a "FAIR" (predicted) price, often anchored on the most liquid venue such as Binance, drives the strategies. — [Podwise, FwM S6E2](https://podwise.ai/episodes/1269492)
- Yan: a firm's own HFT P&L is negatively correlated with mid-frequency crypto returns. Profitable HFT activity tends to come before price drops and HFT losses before rises. He uses this to bias inventory. — [Podwise, FwM S6E2](https://podwise.ai/episodes/1269492)
- John Gu (Caladan, 200+ token launches): token-project market making is often loss-making on its own merits. Firms are paid through a loan-plus-option model (they take market risk and delta-hedge the embedded options) or a retainer model (roughly "$2,000, $5,000 a month", with the project carrying the P&L risk). Market makers also earn from prop trading and arbitrage. — [FwM S7E30 page](https://www.flirtingwithmodels.com/episodes/BC4DCW1fPMh)
- Gu: small tokens often lack organic flow, have tightly controlled insider-driven supply, and show washed volume on lower-tier venues. Quoting them sustainably is hard without project support. The environment is adversarial: informed and insider flow, spoofing, predatory arbitrageurs in DeFi pools. — [FwM S7E30](https://www.flirtingwithmodels.com/episodes/BC4DCW1fPMh)
- Gu traded the Korean "kimchi premium" in the ICO era and cites a 20%-50% range. This is a historical, 2017-2018-era cross-exchange arb that depended on capital controls. — [FwM S7E30](https://www.flirtingwithmodels.com/episodes/BC4DCW1fPMh)
- The LightSpringFox chapter list includes "Independent Market Making", "Edges", "Technical vs Analytical", "Parameter Tuning", "Model Edge" and "Market fragmentation". I could not access the episode content beyond the chapters. — [YouTube FwM S5E2](https://www.youtube.com/watch?v=17AIvA6R7JY)

**Cross-exchange / venue-inefficiency arbitrage**
- CWT 263, Andres Granger, "Exploiting Market Inefficiencies in Crypto" (South Korea). Title only; no detail captured. — [CWT 263](https://chatwithtraders.com/episode/263-andres-granger-making-it-in-south-korea-exploiting-market-inefficiencies-in-crypto)
- Colkitt episode topics include "Arbitrage opportunities in crypto markets" and "Flash loans and risk-free trading". — [CWT 313](https://chatwithtraders.com/episode/313-doug-colkitt)

**Liquidation / event trading**
- Doug Colkitt (ex-Citadel HFT): leverage builds up out of sight, liquidity disappears, liquidation cascades accelerate, and traders who think they are hedged still get wiped out. Topics include the "October 10, 2025 Crypto Massacre", market-maker behaviour in crises, CEX liquidity problems, Hyperliquid vault liquidation dynamics and insurance-fund models. — [CWT 313](https://chatwithtraders.com/episode/313-doug-colkitt)

**Funding-rate / basis carry**
- Austin King (Nomina) video on funding-rate arbitrage and delta-neutral perp-DEX strategies. Title only; the guest is a product founder. — [YouTube](https://m.youtube.com/watch?v=H4X0mS5OOfc)
- The podcast "Odds on Open" has an episode that "unpacks the mechanics of delta-neutral perpetual futures funding rate arbitrage". Episode not identified. — [Apple Podcasts](https://podcasts.apple.com/us/podcast/odds-on-open/id1802640849)
- [marketing] An Italian YouTube video (2025-08-01) claims funding-rate arbitrage returns "over 30-40%" on stablecoins. Unverified; ignore it as evidence. — [YouTube SoftDive](https://www.youtube.com/watch?v=TOoO6liLZHs&vl=en-US)
- Mechanism note (non-podcast): on Binance, funding equals the 0.01% per 8h interest component whenever the premium index is between -0.04% and 0.06%. That puts the baseline carry at roughly 0.03%/day (~11% a year, gross, before fees and margin costs) when perps are mildly in contango. — [DataDrivenInvestor explainer](https://medium.datadriveninvestor.com/understanding-perpetual-swap-funding-arbitrage-7d07e31a7e13) (dated explainer; check the exchange's current rules)
- Academic (not a podcast, 2026): Pindza models CEX-DEX funding-rate arbitrage as a basis trade. Its framing covers risk decomposition, stress testing and "venue uncertainty". — [Springer, Digital Finance 2026](https://link.springer.com/article/10.1007/s42521-026-00213-3)

**Trend following / time-series momentum (Carver, TTU)**
- Rob Carver, SI217: optimal time frames for trend following and how trend differs from short-term trading. A YouTube Music listing says it covers "the importance of analyzing trading costs if you have a small account". — [TTU SI217](https://www.toptradersunplugged.com/captivate-podcast/si217-finding-the-optimal-trend-following-allocation-ft-rob-carver/); [YouTube Music](https://music.youtube.com/podcast/Zlja8e7k-x4)
- Carver/TTU summary: part of trend-following returns comes from equity-risk-premium exposure, and it is "harder than it looks". — [biggo summary](https://finance.biggo.com/podcast/542e5dd46b944eea)
- Carver, SI335, trend vs mean reversion. The description opens with a $100k account across 10 markets growing to $200k (a framing example). — [Spotify SI335](https://open.spotify.com/episode/6vuvCwbgh1nmlxlp8PGNd9)

**Recent venue landscape (FwM 2025-2026)**
- FwM recently interviewed founders of Lighter (decentralized exchange), Variational, and QFEX (24/7 centralized perps on traditional assets). This is a sign of where crypto market structure is moving (perp DEXs, RWA perps). — [FwM feed](https://feeds.captivate.fm/flirting-with-models/)
- An RWA-perp commentary on X: rolling a CME gold long costs ~6%/yr, while one perp venue's funding ranged around 12%+ ("a delta of 600 bps"). This suggests possible carry dislocations on new RWA perp venues. — [X post](https://x.com/diogenes/status/1916608591903261094) [weak, single social-media source]

### Inferences
- The user's ~1-1.5 bps adverse-selection loss on BTC/ETH on the top venues fits Yan's description. With tens of ms of home latency the operator is in the "slow 1% of the time" bucket structurally, not occasionally. More tuning is unlikely to fix this. The practitioner-endorsed alternatives are (a) less competitive venues/pairs whose quirks can be learned, or (b) moving to horizons where latency does not matter.
- Yan's lead-venue FAIR price is consistent with the user's recent S3-E03 lead-venue fair-value experiment. The practitioner point is that such a signal is necessary but not enough without matching latency.
- Liquidation cascades (Colkitt) are tail risks for any carry or MM book, and also possible event opportunities. No guest gave numbers on systematic liquidation trading for small operators.
- Funding carry looks like the most capital-scalable, least latency-sensitive option for $10k-$100k. Baseline Binance funding (~11%/yr gross) is a mechanical floor during contango regimes. Real net yield depends on fees, margin, rebalancing and regime (2021 levels were far higher than more recent years). I found no podcast with current-dated net yields.

### Gaps
- No podcast episode found with concrete, dated, net funding/basis yields for 2025-2026. The 2021 bull-market funding levels (often cited as 20-60%+ annualized) are from memory and not sourced here, so do not cite them.
- No practitioner podcast with concrete stat-arb/pairs, cross-sectional momentum or ML-on-order-flow results in crypto. Ernest Chan, Quant Radio, Better System Trader, Algorithmic Advantage, Kevin Davey and The Quant Prof were not reached within the tool budget.
- DEX MEV for small operators: no podcast found. Gu and Yan say only that on-chain latency means paying block producers (priority fees, Solana spam), which is a structural disadvantage for a small player.
- LightSpringFox "Independent Market Making" content: chapters only; no transcript accessed.

---

## How practitioners research and validate (walk-forward, OOS, deflated Sharpe, multiple testing, backtest overfitting, paper vs live gaps, transaction cost modeling)

### Takeaway
Lopez de Prado's QuantCon 2018 talk is the canonical checklist. Its seven pitfalls each come with a specific fix, ending with backtest overfitting and the deflated Sharpe ratio. Practitioners (Yan) add that what matters most is something that works live at any size, plus close reading of raw exchange data to catch bad prints and bugs.

### Cited Findings
- Lopez de Prado, "The 7 Reasons Most Machine Learning Funds Fail" (QuantCon 2018; SSRN 3031282, 2017). Pitfalls and fixes: (1) Sisyphean quants working in silos, fixed by a team-based meta-strategy paradigm; (2) integer differentiation that destroys memory, fixed by fractional differentiation; (3) inefficient time-bar sampling, fixed by dollar/volume bars ("information clock"); (4) wrong labeling with fixed horizons, fixed by the triple-barrier method; (5) non-IID samples, fixed by sample weights based on uniqueness; (6) cross-validation leakage, fixed by purged k-fold CV with embargo; (7) backtest overfitting, fixed by the deflated Sharpe ratio. — [YouTube talk](https://www.youtube.com/watch?v=BRUlSm4gdQ4); [Papers With Backtest summary](https://paperswithbacktest.com/blog/the-7-reasons-most-machine-learning); [SSRN](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=3031282)
- The talk's slides cite Bailey, Borwein, Lopez de Prado and Zhu (2014), "The effects of backtest overfitting on out-of-sample performance", Notices of the AMS 61(5). — [SSRN slides](https://papers.ssrn.com/sol3/Delivery.cfm?abstractid=3031282)
- The full 10-lecture "Advances in Financial Machine Learning" series is free on SSRN (Lecture 10/10 = the 7 reasons talk). A 2024 follow-up with Zoonekynd, "Why Has Factor Investing Failed?", argues that specification errors such as over-controlling for colliders explain erratic factor-strategy performance. — [quantresearch.org lectures](https://quantresearch.org/Lectures.htm)
- Jeff Yan: the top priority is something that works live, at any scale: high Sharpe, consistent, robust to tail events. Spend a lot of time looking at raw exchange data to filter out "liars" (bad data) and catch bugs. Prefer defenses you can deploy quickly against adversarial algorithms over complex prediction. — [Podwise, FwM S6E2](https://podwise.ai/episodes/1269492)
- LightSpringFox chapters "Change in Production", "Parameter Tuning" and "Managing Technology Risk" suggest the episode covers the gap between research and live trading. Content not accessed. — [YouTube FwM S5E2](https://www.youtube.com/watch?v=17AIvA6R7JY)
- Carver's SI217 covers analysing trading costs for small accounts. His 2016 blog argues that minimum fees make small positions uneconomic, which caps diversification for small accounts. — [YouTube Music SI217](https://music.youtube.com/podcast/Zlja8e7k-x4); [qoppac blog](https://qoppac.blogspot.com/2016/03/diversification-and-small-account-size.html)

### Inferences
- For the user's workflow (backtest sweeps against a 0.3 bps bar): each parameter sweep is a multiple-testing exercise. The number of configurations tried should be recorded and the best result deflated (DSR), not taken at face value. Purged/embargoed splits matter whenever labels overlap in time, which they do for fill-markout labels.
- Dollar/volume bars (Lopez de Prado) are a natural fit for crypto's 24/7, bursty activity when building any mid-frequency signal.
- Yan's "raw data liars" point matters directly for a multi-venue Rust system: venue timestamp skew and bad prints can create fake edge in backtests.

### Gaps
- No podcast found with quantified paper-vs-live slippage in crypto (e.g. how many bps backtests overstate). Ernest Chan and Kevin Davey talks on walk-forward and incubation periods were not reached.
- Bailey/Lopez de Prado "Probability of Backtest Overfitting" (CSCV) talk not separately located; it is known from the paper literature but not cited here.

---

## Where do small players have an edge vs firms (capacity niches, illiquid markets, slower horizons)?

### Takeaway
Practitioners point to three niches: small or quirky venues (Yan), strategies too small for firms to bother with, and horizons slow enough that latency no longer matters. They warn that smaller and illiquid markets bring more toxic flow, insider-controlled supply and washed volume (Gu). Options/volatility traders (Sinclair) describe edge as specific and hard-won, not generic.

### Cited Findings
- Yan: either compete on Binance through alpha, or go to small, lesser-known exchanges and exploit infrastructure and API quirks. Avoid mid-tier venues, where competition is fiercest. — [Podwise, FwM S6E2](https://podwise.ai/episodes/1269492)
- Yan: for retail-style participants, human reaction time cannot tell 100 ms from 10 s. Latency-insensitive horizons are a different game from HFT. — [Podwise, FwM S6E2](https://podwise.ai/episodes/1269492)
- Gu: illiquid small tokens carry high adverse-selection and manipulation risk (insider supply, washed volume, spoofing). Without project payment, quoting them sustainably is hard. — [FwM S7E30](https://www.flirtingwithmodels.com/episodes/BC4DCW1fPMh)
- Euan Sinclair (ex-options market maker) has several recent long-form interviews on what edge is for retail. In one, "Edge for Retail Options Traders" (Outlier Podcast Ep 51, 2023-11-02), he calls 0DTE options the "hard drugs" of retail trading and warns against holding losing positions. I did not access the full content. — [Spotify Outlier Ep 51](https://open.spotify.com/episode/2HzA3jR6ae8QDTa1gzik49); [Sharpe Two EP 1 listing](https://music.youtube.com/podcast/EVQCpttDkqA); [YouTube "The Truth About What Actually Works"](https://www.youtube.com/watch?v=Rzae3gyhpwc)
- A Moontower (Kris Abdelmessih) piece summarising Sinclair's "hard earned trading wisdom" includes "the hard leg is where the money is". The full page did not load. — [Medium/Moontower](https://medium.com/@moontower/hard-earned-trading-wisdom-b371d60a55fe) (snippet only)
- Carver: small accounts hit minimum-fee limits that cut diversification. Costs must be analysed before choosing trading speed. — [qoppac blog](https://qoppac.blogspot.com/2016/03/diversification-and-small-account-size.html); [SI217 listing](https://music.youtube.com/podcast/Zlja8e7k-x4)

### Inferences
- For this operator, "slower horizon plus a capacity niche" points to funding/basis carry across venues, slow trend/TSMOM on a crypto basket sized under Carver-style cost limits, or MM on a small venue/pair where they can learn the quirks. Continuing top-venue BTC/ETH MM against firms with co-location does not fit the practitioner advice.
- Smaller venues trade latency competition for counterparty and venue risk. Colkitt (liquidation cascades) and Gu (FTX infrastructure impact) both stress venue-failure tail risk, so any small-venue strategy needs position caps per venue.

### Gaps
- No podcast guest quantified the capacity at which crypto niches stop working for small operators.
- Ernest Chan (crypto/ML talks), Quant Radio, Better System Trader, Algorithmic Advantage, Kevin Davey and The Quant Prof were not searched within the ~15-call budget. These are the main remaining sources to mine for stat-arb, mean reversion and walk-forward methodology.
- Odd Lots: only the 2022 SBF/Levine "How to Make Money in Crypto" episode surfaced. It is historical only and its credibility is compromised by FTX's collapse. No Odd Lots crypto basis/HFT episode from 2024-2026 was identified.
