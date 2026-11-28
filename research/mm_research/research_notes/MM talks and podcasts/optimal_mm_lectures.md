# Optimal Market Making and Microstructure: Lectures and Conference Talks

Scope note: I cannot watch video. Takeaways below come from talk slide PDFs, YouTube descriptions, paper abstracts behind the talks, and one practitioner write-up. Each claim is tagged [strong] (primary slides or paper with data), [weak] (single source, indirect, or not verified against the talk itself) or [marketing]. Search budget was about 15 calls, so coverage is uneven (see Gaps).

## Quoting models as presented in talks (AS, GLFT, Cartea-Jaimungal, Lehalle, Gueant, Stoikov microprice, Cont OFI): parameter estimation, alpha in the reservation price, inventory, P&L sources

### Takeaway
The talks and write-ups I could reach agree on the structure: quotes = (fair value + alpha) - skew * inventory +/- half-spread, where half-spread and skew come from fill intensity lambda(delta) = A*exp(-k*delta), volatility sigma and risk aversion gamma. A, k and sigma are refit on rolling windows of minutes. The one public crypto GLFT backtest that makes money does so on maker **rebates**, not spread capture. A retail-fee operator has no rebate, so the model alone is not expected to close a -1 to -1.5 bps/fill gap.

### Cited Findings
- **Sasha Stoikov, "The Microprice: Estimating the fair price, given the state of the order book"** (YouTube video, about 6 years old as of 2026, so about 2020; about 23K views). Link: https://www.youtube.com/watch?v=0ZHypIAxYNo (linked from his repo) — [GitHub sstoikov/microprice](https://github.com/sstoikov/microprice); the views and age are from a [YouTube playlist listing](https://m.youtube.com/playlist?list=PLZO3KoAfW941t-3IcZMAl4yxW8F5ckieI). [strong for existence, weak for date]
- The underlying paper, "The Micro-Price: A High Frequency Estimator of Future Prices" (SSRN, posted 19 May 2017, revised 3 Jun 2020). It defines the micro-price as the limit of a sequence of expected mid-prices. It is a martingale by construction, and it is written as an adjustment to the mid that depends on the **bid-ask spread and the imbalance**, estimated from high-frequency data. It predicts short-term prices better than the mid or the weighted mid — [SSRN 2970694](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=2970694). [strong]
- **Rama Cont, "Price dynamics in limit order markets: a multi-scale stochastic model and its hydrodynamic limit"**. Isaac Newton Institute, Systemic Risk programme, 8 Oct 2014 (uploaded to the INI Seminar Room 1 channel in Dec 2025) — [YouTube](https://www.youtube.com/watch?v=aE32_dIwIg0); [INI seminar page](https://www.newton.ac.uk/seminar/30789). The description has no takeaways. [strong for metadata only]
- The OFI result that Cont's talks build on (Cont, Kukanov, Stoikov, "The Price Impact of Order Book Events", NYSE TAQ data, 50 US stocks): over short intervals, price changes are driven mainly by order flow imbalance at the best bid/ask. The relation is linear, with slope **inversely proportional to market depth**. Combined with a scaling argument, this gives the square-root volume-impact law — [arXiv 1011.6402](https://arxiv.org/abs/1011.6402); [Stoikov site](http://www.sashastoikov.com/finance/2015/3/12/the-price-impact-of-order-book-events). [strong]
- **Olivier Gueant, "Optimal market making"** (survey paper, 2016/2017). It frames the market maker's problem as having "both static and dynamic components" — [arXiv 1605.01862](https://arxiv.org/abs/1605.01862); [HAL](https://hal.science/hal-02862554). The original GLFT paper is "Dealing with the Inventory Risk" (2011) — [arXiv 1105.3115](https://arxiv.org/abs/1105.3115). I found no recorded Gueant or Lehalle talk on these. [strong for papers]
- **GLFT practitioner calibration (hftbacktest tutorial, Binance Futures ETHUSDT Oct 2022 and LTCUSDT Jul 2023)** — [hftbacktest GLFT tutorial](https://hftbacktest.readthedocs.io/en/latest/tutorials/GLFT%20Market%20Making%20Model%20and%20Grid%20Trading.html). This is not a talk, but it is the most concrete public recipe for crypto:
  - A and k: regress log(lambda) = log A - k*delta, using measured trade-arrival intensity at each depth from mid. Refit only on the nearest ~70 ticks, because the exponential overestimates intensity near mid and underestimates it deep in the book. [strong for the recipe, weak for generality]
  - sigma: std of mid-price changes (scaled). Window: 10 minutes. Refit A, k and sigma every 5 s. gamma is chosen arbitrarily (0.05). [strong as documented]
  - Formulas: c1 = (1/(xi*Delta)) log(1 + xi*Delta/k); c2 = sqrt( gamma/(2*A*Delta*k) * (1 + xi*Delta/k)^(k/(xi*Delta)+1) ); half_spread = (c1 + Delta/2 * c2 * sigma) * adj1; skew = c2 * sigma * adj2; reservation = mid - skew * position. Quotes are clamped so they never cross the touch (bid <= best bid, ask >= best ask). [strong]
  - Raw GLFT without adjustment factors gave a 1-day Sharpe of **-246** (return -2.06%). With adj1 = 1 and adj2 = 0.05 it gave Sharpe 1.2 over 1 day and 16.3 over 5 days. A grid overlay gave about 19.8. [strong as reported; 5-day samples are tiny, so weak as evidence of edge]
  - The backtests assume a **0.005% maker rebate** (fee model -0.00005 maker / 0.0007 taker). The tutorial says profits come from rebates, earned by keeping volume high with constant quoting. [strong]
  - Caveats the author lists: fair value = mid (no micro-price or cross-asset forecast), queue position ignored when measuring intensity, and only inventory risk in the skew. [strong]
- The quant.stackexchange question on calibrating lambda/k for AS and GLFT points to an earlier answer by Lehalle that refers to work with Sophia Laruelle. The page itself has no calibration recipe — [quant.SE 77518](https://quant.stackexchange.com/questions/77518/how-does-one-calibrate-lambda-in-a-avellaneda-stoikov-market-making-problem-lead). [weak]

### Inferences
- In the GLFT tutorial, the uncalibrated "textbook" model loses badly. Making it work required shrinking the inventory skew 20x (adj2 = 0.05) and relying on rebates. A model-based quoter is therefore not a fix by itself. Its value for this bot is to give principled, data-fit levels for spread and skew (the core params were never tuned), not to create edge.
- Taking the rebate out of that backtest (0.5 bps per fill earned vs. paying retail maker fees) would plausibly flip it negative. This matches the operator's finding that alpha tweaks move results only inside 0.3 bps: the gap is structural (fees, queue, adverse selection), not a missing signal.
- The OFI slope is inversely proportional to depth. Raw OFI therefore needs normalising by current depth per venue. Unnormalised OFI across Binance/Coinbase/Kraken would give inconsistent shifts, which could explain a "within noise" result.
- The microprice depends on the spread state. On ETH/BTC books that sit at 1 tick most of the time on Binance, the adjustment is bounded within the spread and is likely smaller than the 3 bps adverse move at 5 s.

### Gaps
- No Cartea-Jaimungal recorded lecture (Fields, Oxford-Man) was located; the search returned only spam trading videos. Their book (Algorithmic and High-Frequency Trading, 2015) is the standard reference, but I did not verify talk content.
- No recorded Lehalle, Gueant, Almgren, Bouchaud/Lillo or O'Hara talk content was retrieved. The Bouchaud search returned nothing relevant.
- I found no talk source on the share of MM P&L from spread vs. alpha vs. rebates, beyond the hftbacktest statement that profits there come from rebates.
- Online gamma adaptation: no source gave a data-driven method; the tutorial sets gamma arbitrarily.

## Queue position value, latency and small operators (Moallemi and Yuan, Maglaras)

### Takeaway
Queue position is worth a large fraction of the half-spread on large-tick books. The back of the queue earns much less because it gets filled mainly by large, informed trades. A paper simulator that assumes first-in-queue overstates both fill probability and fill quality.

### Cited Findings
- **Ciamac Moallemi, "The Value of Queue Position in a Limit Order Book"**. Market Microstructure: Confronting Many Viewpoints conference, Institut Louis Bachelier, Paris, Dec 2014 (slides) — [slides PDF](http://market-microstructure.institutlouisbachelier.org/uploads/91_7%20MOALLEMI%202014-12-paris-mm-queue-value.pdf). Paper: Moallemi and Yuan, "A Model for Queue Position Valuation in a Limit Order Book" — [PDF](https://moallemi.com/ciamac/papers/queue-value-2016.pdf); [SSRN 2996221](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=2996221).
  - Model: a latent efficient price moves by permanent impact lambda per trade plus exogenous jumps. Order value is V(q, delta) = alpha(q) * (delta - beta(q)), i.e. **fill probability times (half-spread + rebate minus expected adverse selection conditional on a fill)**. Both terms depend on queue position q. [strong]
  - BAC, 9 Aug 2013 (queue of about 50k shares, rebate of about 0.3 ticks): value 0.41 ticks at the front, 0.15 ticks at 50k shares and 0.13 ticks at 70k. The front-vs-back difference is 0.26 ticks. [strong]
  - "Value of queue position can be very large. For some stocks, it has same order of magnitude as the half-spread," so quoting must account for it. [strong]
  - The effect is largest for large-tick assets (spread pinned at one tick, long queues). Low-latency investment is driven by queue priority, especially right after a price change, when a new queue forms. [strong]
  - Orders at the back of the queue fill mostly against big trades, which tend to precede price moves. That means higher adverse selection and lower value. [strong]
  - Data: NASDAQ ITCH market-by-order, Aug 2013, BAC/CSCO/GE/F/INTC/PFE/PBR/EEM/EFA. [strong]
- **Costis Maglaras, "Limit order book markets: a queueing systems perspective"**. CFM-Imperial Distinguished Lecture Series, May 2015 (228-slide deck) — [slides PDF](https://www.imperial.ac.uk/media/imperial-college/research-centres-and-groups/cfm-imperial-institute-of-quantitative-finance/events/distinguished-lectures/Maglaras-Lectures.pdf).
  - Adverse selection is modelled as a race between up and down price-jump rates (kappa+, kappa-) over the expected wait d until your order fills: P(fill) = kappa-/kappa + (kappa+/kappa) e^{-d*kappa}; P(adverse | fill) = kappa-(1 - e^{-d*kappa}) / (kappa- + kappa+ e^{-d*kappa}). Longer expected wait means higher conditional adverse-fill probability. [strong]
  - Model vs. backtest on ITCH, Aug 2013, BAC: order value 0.14 vs 0.14, fill probability 0.62 vs 0.60, adverse selection 0.57 vs 0.57, value at front 0.36 vs 0.31. The model matches the backtest closely. [strong]
  - Three time scales: events (ms to s), queue delays (s to min) and intraday rates (min to hrs). When queues are small, latency to the exchange shows up as a fill-probability question. [strong]
  - Market makers must manage flow toxicity by cancelling, or by trading aggressively, when flow imbalance becomes significant. [strong as stated; qualitative]
  - Expected queue delay is highly predictable cross-sectionally across exchanges (R^2 of 76-87% vs. ARCA). [strong]
- Guo et al. (2015) cite the Moallemi and Yuan empirical finding that queue-position value is of the same order as the half-spread — [arXiv 1505.04810](https://arxiv.org/pdf/1505.04810). [strong, secondary]

### Inferences
- The bot's paper fills assume first in queue, which in the Moallemi/Maglaras framework is the most favourable case: highest fill probability and lowest adverse selection. The measured -3 bps 5 s markout is therefore probably an optimistic bound. Live, from the back of a Binance ETH/BTC touch queue with tens of ms latency, fills would be fewer and more toxic.
- The operator should model queue position in paper fills: count only volume traded through the queue ahead since order placement, and add cancels-ahead heuristics. It should also measure markout conditional on simulated queue position. Expect edge at fill to shrink and markouts to worsen.
- A practical way to use V(q, delta) = alpha(q)(delta - beta(q)) is as a quote/no-quote filter: quote only when expected half-spread + rebate - fee exceeds the conditional adverse selection beta(q). Retail fees make delta - beta negative at the touch on large-tick pairs, which implies quoting less often or one level back.
- The Maglaras result that P(adverse | fill) rises with expected wait supports cancelling resting orders when the queue ahead is long and imbalance turns against you, rather than requoting on a fixed 500 ms timer.

### Gaps
- I found no recorded video of either talk (only slides). I did not search for a Moallemi YouTube recording.
- I found no crypto-specific estimate of queue value (Binance spot ETH/BTC tick sizes relative to price differ from 2013 US equities).

## Crypto-specific microstructure talks (Menkveld, Kaiko, Paradigm, Talos, Hasbrouck)

### Takeaway
I located only podcast and webinar listings, no transcripts with concrete crypto market-making numbers. This section is thin.

### Cited Findings
- **Albert Menkveld, "Do Market Makers Improve Markets?"** The Sophron Network podcast (Vincent Brandsma), about 2025-2026. It covers what HFTs do for, and to, other market participants — [Spotify](https://open.spotify.com/episode/4UiQ9gxa7BsV0RvEgS1tUC); [LinkedIn post](https://www.linkedin.com/posts/albertjmenkveld_finance-markets-trading-activity-7518668658743619585-7BPK). No transcript was retrieved. [weak]
- Menkveld's own media page lists talks such as "Are high-frequency traders a basic 'evil' for institutional investors?" (U Notre Dame, Aug 2015) — [albertjmenkveld.com/media](https://albertjmenkveld.com/media/). [weak]
- The Microstructure Exchange (TME) webinar series archives recordings, papers and slides, including Menkveld, "Does News Trading Crowd Out Value Trading?" — [TME past talks](https://microstructure.exchange/past-talks.html). My scraper did not extract the dates or abstracts. [weak]
- Sasha Stoikov, a talk on the "microstructure of cointegrated assets" at the NYU Brooklyn Quant Experience Lecture Series (announced on X; date given only as Thursday 4/15, year not shown) — [X @SashaStoikov](https://x.com/SashaStoikov). This is relevant to lead-lag fair value across venues, but no content was retrieved. [weak]
- A Binance Square post titled "Crypto Market Microstructure: The Hidden Risk of Adverse Selection" — [Binance Square](https://www.binance.com/en/square/post/378906294760170). This is unvetted user content. [marketing/weak]

### Inferences
- The TME archive is the most promising next step for crypto market-making recordings. A follow-up should browse it by hand for crypto/AMM sessions.

### Gaps
- No Kaiko, Paradigm, Talos, Jump/Wintermute or Hasbrouck lecture with crypto market-making content was found within the budget.
- No talk data on Binance/Coinbase/Kraken adverse selection or markout magnitudes.

## Lecture series with recorded videos (QuantCon, Paris microstructure conference, CFM-Imperial, Oxford-Man, Fields, INI)

### Takeaway
The confirmed sources with material are the Paris "Market Microstructure: Confronting Many Viewpoints" conference (slides on institutlouisbachelier.org), the CFM-Imperial Distinguished Lectures (slide PDFs on imperial.ac.uk), the Isaac Newton Institute seminar channel (Cont 2014 video), and The Microstructure Exchange webinars.

### Cited Findings
- Paris Market Microstructure conference (Institut Louis Bachelier) hosts slide uploads, for example Moallemi Dec 2014 — [slides](http://market-microstructure.institutlouisbachelier.org/uploads/91_7%20MOALLEMI%202014-12-paris-mm-queue-value.pdf). [strong]
- CFM-Imperial Distinguished Lectures: Maglaras slides, May 2015 — [PDF](https://www.imperial.ac.uk/media/imperial-college/research-centres-and-groups/cfm-imperial-institute-of-quantitative-finance/events/distinguished-lectures/Maglaras-Lectures.pdf). [strong]
- Isaac Newton Institute, SYR programme: Rama Cont, 8 Oct 2014 — [YouTube](https://www.youtube.com/watch?v=aE32_dIwIg0). [strong]
- The Microstructure Exchange webinar archive — [TME](https://microstructure.exchange/past-talks.html). [strong for existence]

### Inferences
- For this bot, the slide decks with empirical numbers (Moallemi, Maglaras) are more useful than videos of pure theory, because they give a decomposition (fill probability x (spread - conditional adverse selection)) that can be computed directly from the bot's own fill logs.

### Gaps
- QuantCon, Quant Strats, QuantMinds, Fields, Oxford-Man and Baruch recordings were not checked within the budget.
- I did not obtain YouTube chapter lists or transcripts for any talk.
