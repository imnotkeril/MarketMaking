# How professional market makers quote: models, alpha, adverse selection, queue, inventory (crypto focus)

Context for the reader: the bot quotes one bid and one ask at the touch on BTC/ETH spot on Binance, Coinbase and Kraken. It requotes every 500 ms, sets spread = base x regime multiplier, skews linearly with inventory, and has no model-based quoting. Per fill it has about +2 bps edge at fill against about -3 bps 5 s markout, so it loses about 1-1.5 bps per fill. The microprice/OFI shift, toxicity-adaptive spreads, venue offsets, event-driven requotes, lead-venue fair value and side-pull tests all came out within noise.

Tags: [strong] = peer-reviewed or a large, carefully inferred empirical study; [weak] = small sample, a single preprint, an unverified formula recalled from memory, or my own inference; [marketing] = vendor or firm content that sells something.

Research budget note: about 16 web calls. Several requested sources could not be fetched and are listed under Gaps: Makarov-Schoar, the Cartea-Jaimungal-Penalva book, Huang-Lehalle-Rosenbaum, Lehalle's book, Bouchaud et al., Hasbrouck, firm blogs from Wintermute/GSR/Keyrock/Paradigm/Jump, and perp-hedging write-ups.

---

## 1. Avellaneda-Stoikov / GLFT / Cartea-Jaimungal: formulas, calibrating kappa and A, practical weaknesses

### Takeaway
The models give one reservation price, a mid shifted against inventory, and one optimal half-spread, which is set by the fill-intensity decay k and the risk aversion gamma. They are inventory-risk models and contain no adverse-selection term. In crypto practice, calibrated AS ends up behaving as a "quote deeper, fill less" rule: it loses less per fill but is still negative.

### Cited Findings
- **AS (2008) reservation price and spread** [strong]: r = s - q*gamma*sigma^2*(T-t); total spread delta_a + delta_b = gamma*sigma^2*(T-t) + (2/gamma)*ln(1 + gamma/kappa). kappa is the "order book liquidity" parameter: a larger kappa means a denser book and a tighter optimal spread. — [Hummingbot technical deep dive](https://hummingbot.org/blog/technical-deep-dive-into-the-avellaneda--stoikov-strategy/); original paper [Avellaneda & Stoikov PDF](https://people.orie.cornell.edu/sfs33/LimitOrderBook.pdf)
- **Fill-intensity model** [strong]: lambda(delta) = A*exp(-k*delta), where delta is the distance of the quote from the reference price. A and k are positive constants "calibrated on trade-by-trade limit order book data". — [Guéant-Lehalle-Fernandez-Tapia, arXiv 1105.3115](https://arxiv.org/html/1105.3115v5)
- **GLFT exact quotes with an inventory bound Q** [strong]: delta_b(t,q) = (1/k)*ln(v_q/v_{q+1}) + (1/gamma)*ln(1 + gamma/k), and delta_a(t,q) = (1/k)*ln(v_q/v_{q-1}) + (1/gamma)*ln(1 + gamma/k). Here v solves a linear ODE system. At q = Q the bid is removed, and at q = -Q the ask is removed. — [arXiv 1105.3115](https://arxiv.org/html/1105.3115v5)
- **GLFT example parameters** [strong]: sigma = 0.3 tick/sqrt(s), A = 0.9 /s, k = 0.3 /tick, gamma = 0.01 /tick, T = 600 s. — [arXiv 1105.3115](https://arxiv.org/html/1105.3115v5)
- **GLFT asymptotic closed form, recalled from the paper (exact typography not checked in this fetch)** [weak, verify against PDF section 4]: delta_b ≈ (1/gamma)ln(1+gamma/k) + ((2q+1)/2)*sqrt( (sigma^2*gamma)/(2kA) * (1+gamma/k)^(1+k/gamma) ), and delta_a ≈ (1/gamma)ln(1+gamma/k) - ((2q-1)/2)*sqrt(same). This means half-spread = a constant part plus a skew term that is linear in q, with slope sqrt(sigma^2*gamma/(2kA)*(1+gamma/k)^(1+k/gamma)). The authors' abstract confirms that the closed forms come "based on a spectral characterization of the optimal quotes". — [arXiv abs 1105.3115](https://arxiv.org/abs/1105.3115), [PDF](https://arxiv.org/pdf/1105.3115)
- A multi-asset generalisation ("closed-form approximations ... suitable for practical use") uses risk limits Q per asset. — [Guéant/Bergault et al., arXiv 1810.04383](https://arxiv.org/pdf/1810.04383)
- **How Hummingbot fits kappa/A online** [marketing/weak]: a `trading_intensity` estimator fits alpha (A) and kappa over a rolling buffer of 200 ticks by default. Volatility comes from an `instant_volatility` indicator, and the bot needs the buffer to fill (about 200 s) before quoting. — [Hummingbot AS strategy docs](https://hummingbot.org/strategies/v1-strategies/avellaneda-market-making/)
- Hummingbot's derivation of kappa from user min/max spread inverts the AS spread formula: kappa = gamma / (exp(spread*gamma - sigma^2*gamma^2/2) - 1). In practice kappa becomes a knob tied to the user's chosen spread, not a fill-rate estimate. — [Hummingbot deep dive](https://hummingbot.org/blog/technical-deep-dive-into-the-avellaneda--stoikov-strategy/) [marketing/weak]
- **Empirical crypto test of an AS-style arm** [weak-to-moderate; author-controlled replication package]: on 91 Bybit coin-days, an AS-style arm lost -0.54 bp per fill against -0.91 bp at the touch. It took only 9.2% as many fills, was still negative on 66 of 91 days, and its advantage was not significant when clustered by coin. Its diagnostics showed it "behaving as a depth rule". — [Daru Finance, "Quoting the Touch Does Not Pay Its Adverse Selection" (SSRN 7461901)](https://daru.finance/research/crypto-adverse-selection)
- **Cartea-Donnelly-Jaimungal**: adding an LOB volume-imbalance signal to the optimal-control MM problem "considerably boosts the profits", because it "reduces adverse selection costs and positions LOs in the book to take advantage of favorable price movements". This was Nasdaq data with a Markov-chain-modulated jump model. — [SSRN 2668277](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=2668277) [strong for equities]

### Inferences
- Plain AS/GLFT does not fix this bot's problem. Its spread term (1/gamma)ln(1+gamma/k) prices fill intensity, not toxicity, so on its own it only moves quotes deeper. The adverse-selection fix in the Cartea et al. lineage is to add a drift or alpha term, conditioned on imbalance, to the reservation price.
- The useful practical part of GLFT for this bot is the inventory skew slope, which scales with sigma*sqrt(gamma/(kA)), plus the hard limit Q at which one side is removed. The bot already has linear skew, so GLFT mainly offers a principled way to scale that skew with sigma and fill rate.
- How to calibrate A and k (standard practice, my inference) [weak]: for each distance delta from mid in ticks or bps, count the hits per second that would have reached a resting order at that distance, using the trade tape plus queue-depletion logic. Then fit log(rate) = log A - k*delta by OLS on a rolling window of 10-60 minutes, refit every few seconds to minutes, and EWMA-smooth the result. Hummingbot's rolling buffer is a crude version of this.

### Gaps
- I did not fetch the Cartea-Jaimungal-Penalva book (2015) or Cartea-Jaimungal-Ricci ambiguity-aversion papers, so their alpha-drift, adverse-selection and ambiguity formulas are not quoted here.
- I found no source that publishes calibrated A/k values for BTC/ETH spot.

---

## 2. Fair value and short-horizon alpha (microprice, OBI, OFI, trade flow, cross-venue lead-lag)

### Takeaway
On crypto, OFI and imbalance predictability at 1-10 s horizons is real but tiny (out-of-sample R^2 of about 0.1-1%) and unstable across sample windows. Binance leads Coinbase in price discovery at 500 ms-1 s horizons. The lead mostly disappears at 100 ms or less, which is below a 500 ms requote loop. The bot's "within noise" results fit this literature.

### Cited Findings
- **Micro-price (Stoikov 2018)** [strong]: defined as the limit of expected future mid-prices conditional on spread and imbalance. It is a martingale by construction, is expressed as "an adjustment to the mid-price that takes into account the bid-ask spread and the imbalance", and is empirically a better predictor of short-term prices than the mid or the weighted mid. It is estimated with a discrete Markov model over imbalance and spread states. — [SSRN 2970694](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=2970694); [Quant Finance 18(12) 2018](https://ideas.repec.org/a/taf/quantf/v18y2018i12p1959-1966.html); [Stoikov slides](https://www.ma.imperial.ac.uk/~ajacquie/Gatheral60/Slides/Gatheral60%20-%20Stoikov.pdf)
- **OFI (Cont-Kukanov-Stoikov 2014)** [strong]: e_n = 1{Pb_n >= Pb_{n-1}}qb_n - 1{Pb_n <= Pb_{n-1}}qb_{n-1} - 1{Pa_n <= Pa_{n-1}}qa_n + 1{Pa_n >= Pa_{n-1}}qa_{n-1}, with OFI_k = sum of e_n over the interval. dP = beta*OFI, where beta is inversely proportional to depth. The **contemporaneous** R^2 averages 65% for 50 NYSE stocks; trade imbalance alone gives 32%, and trades add almost nothing once OFI is included. Excluding price-changing events, R^2 is still 35-60%. — [arXiv 1011.6402](https://arxiv.org/abs/1011.6402), [PDF](https://arxiv.org/pdf/1011.6402)
  - Caveat: this R^2 is contemporaneous (explanatory), not predictive. Predictive power is much smaller (see the next finding).
- **OFI on BTC/USDT, predictive, 1-10 s** [weak-moderate; single-author SSRN 2026]: on Binance.US L2 data, out-of-sample R^2 was **0.17-1.00%** on about 7 days and **0.13-1.06%** on about 17 days. The result "reversed twice as the sample grew": it was null or negative at every horizon on about 9 days. AR(1) of returns matches or beats OFI at every horizon except 10 s. Trade-flow imbalance was never significant, and OFI plus AR(1) together beats either alone. The paper calls the effect "small, real, direction-consistent" but hard to detect below about two weeks of single-venue data. — [Schmalz, SSRN 7227998](https://papers.ssrn.com/sol3/Delivery.cfm?abstractid=7227998)
- **Imbalance and maker fills (Binance BTC perp, live experiment)** [strong; Oxford group, arXiv 2025]: they document "a negative correlation between maker fill likelihood and post-fill returns". Viable maker strategies "often require a contrarian approach, counter-trading the prevailing order book imbalance", and "commonly-cited strategies" are "highly unprofitable". They model "Reversals", situations where a contrarian touch maker works. — [Albers, Cucuringu, Howison, Shestopaloff, arXiv 2502.18625](https://arxiv.org/abs/2502.18625)
- **Cross-venue lead-lag, Binance vs Coinbase (BTC)** [strong; J. Banking & Finance 2026]: Binance (BTC-USDT perp) vs Coinbase (BTC-USD spot) information leadership shares are 68.6% / 31.4% at 1 s, 62.2% / 37.8% at 500 ms, and 54.2% / 45.8% at 100 ms. Another passage gives Binance about 75% at 1 s and 59% at 10 ms. At 10 ms, cross-exchange returns have near-zero correlation. Binance leadership grows on high-volume, volatile days. A Binance price-improving submission is followed by a same-signed improving submission on Coinbase about 30% of the time. Binance's quoted spread averages 1.22 ticks, while Coinbase's relative spread is about 14x larger in bps. — [High-frequency price discovery in fragmented crypto markets (preprint)](https://figshare.com/ndownloader/files/70624365/1); [ScienceDirect version](https://www.sciencedirect.com/science/article/abs/pii/S0378426626002232)
  - Note: their Binance instrument is the **perp**, not spot. The paper notes that Binance spot has "historically lower liquidity and higher noise than the perpetual".
- An older vendor-style lead-lag study found Coinbase leading Kraken by about 1.4 s on BTC spot (event study). — [Traders Magazine](https://www.tradersmagazine.com/news/an-analysis-of-price-discovery-in-bitcoin-spot-markets/) [weak/marketing]
- Deep-learning LOB results: a temporal CNN reached 71% walk-forward directional accuracy at a 2 s horizon on Coinbase BTC. The claim is that "orderbooks have a 'memory' of at least the last 10 seconds". — [arXiv 2010.01241](https://arxiv.org/abs/2010.01241) [weak: accuracy is not bps after costs]

### Inferences
- The lead venue for BTC/ETH price discovery is the **Binance USDT perp**, not Binance spot. A lead-venue fair value built on Binance spot uses a weaker leader. Adding the Binance (or Bybit) perp mid and microprice as the reference is the obvious untested variant. [weak, inference]
- Information share collapses toward 50/50 at 100 ms, so most of the exploitable lead is captured within a few hundred ms. A 500 ms requote, together with WS feed latency, plausibly lands after the move. Lead-lag only pays when reaction latency is much shorter than the lag. [inference]
- Albers et al. find that the profitable direction is often **contrarian** to imbalance for makers: you get filled when imbalance is against you. This fits the bot's "sign flipped by symbol" observation better than a simple microprice shift does. A microprice shift tilts both quotes; the research suggests the better use of imbalance is to *withdraw or deepen the side that imbalance says will be hit*, and to keep the contrarian side in place. [inference]

### Gaps
- I did not fetch Makarov & Schoar (2020, "Trading and arbitrage in cryptocurrency markets"), so I have no numbers on its cross-exchange deviations.
- I found no source with seconds-horizon OBI/OFI R^2 specifically for **ETH** spot or for **Kraken**.
- Funding/basis as a quoting signal: not researched (no source fetched).

---

## 3. Adverse selection, markouts, last-in-queue, quote fading

### Takeaway
Crypto evidence says a quoter at the back of the touch queue loses before fees on every venue measured. About +0.2 to +0.56 bp of captured half-spread is overwhelmed by about 0.85-1.04 bp of 10 s drift. Front-of-queue makers on Hyperliquid BTC earn about +0.32 bp at 5 s versus -0.48 bp for the average maker. The bot's -1 to -1.5 bps per fill is the expected result for a slow, last-in-queue paper quoter, not a bug.

### Cited Findings
- **Last-in-queue touch quoter, 125.8M simulated fills, 9,983 coin-days** [moderate; SSRN 7461901, author replication package; pessimistic queue assumption]. Net 10 s entry markout before fees: **Bybit -0.84 bp, Binance USD-M -0.39 bp, Hyperliquid -0.46 bp**; the 95% intervals, clustered on both month and coin, exclude zero. Decomposition: capture +0.21 / +0.46 / +0.56 bp against adverse drift 1.04 / 0.85 / 1.02 bp. All 15 Binance coins are negative (12 significant). The simulator posts every snapshot (at most every 100 ms) behind all visible size and fills only on overflow. — [Daru Finance](https://daru.finance/research/crypto-adverse-selection)
- **Fill selection**: "Because the quote fills only on trades larger than the queue ahead, it is filled by the book-clearing trades that tend to carry the most drift afterwards." — [Daru Finance](https://daru.finance/research/crypto-adverse-selection) [moderate]
- **CME comparison (front of queue)**: captured half-spread +0.654 bp against drift -0.661 bp, net about 0 on all 13 contracts. — [Daru Finance, companion study](https://daru.finance/research/market-making) (cited from the crypto page) [moderate]
- **Queue priority value in crypto, observed fills** [moderate; cited second-hand via Daru from Albers et al.]: on Hyperliquid BTC perp, July 2025, the average maker fill marks out at about **-0.48 bp** at 5 s before rebate, while traders that "win first place in the queue" earn **+0.32 bp**, a gap of about 0.8 bp. — [Daru Finance citing Albers, Cucuringu, Howison, Shestopaloff](https://daru.finance/research/crypto-adverse-selection)
- **Quoting depth vs rebate (Bybit, 300 coin-days, buy side)**: net per fill improves with depth, from -0.72 bp at the touch to -0.33 bp at level 5, but the fill rate falls to 12% of the touch's. Below a 0.328 bp rebate no level is profitable per quoting opportunity. Between 0.328 and 0.771 bp the deepest level wins, and above about 0.77 bp the touch wins. A residual fee shifts these thresholds one for one. — [Daru Finance](https://daru.finance/research/crypto-adverse-selection) [moderate]
- **Timestamp trap for markout measurement**: 52.7% of Binance USD-M fills share a timestamp with the book update they cause. A mid read "at or before" prices the fill against the post-trade book. On one day the quote rule scored 0.996 when reading strictly before the trade versus 0.620 at or before. — [Daru Finance](https://daru.finance/research/crypto-adverse-selection) [moderate]
- **Latency adverse selection for takers on Bybit/Binance**: a large live experiment sending millions of market orders found "a consistent disadvantage to the trader, pointing to an adverse selection effect" for orders that would be profitable. Liquidity takers face "a moving target" because the book they observed is at least one streaming delay old. — [Albers et al., Quant Finance 2025](https://www.tandfonline.com/doi/full/10.1080/14697688.2025.2515933); [ORA](https://ora.ox.ac.uk/objects/uuid:cdab1de2-7576-42e2-abae-ab12371eba76/files/r1n79h621q) [strong; full text not read, abstract only]
- Adverse-selection components of crypto spreads (Glosten-Harris, Huang-Stoll, MRR decompositions at 1/15/60 min) are studied in [Adverse Selection in Cryptocurrency Markets (Nottingham)](https://nottingham-repository.worktribe.com/OutputFile/40584797) [weak: only table fragments seen]

### Inferences
- **Size the spread against expected markout.** A quote at offset delta is profitable only if delta + rebate - fee > E[markout | fill at delta]. The touch on BTC/ETH Binance is about one tick wide, so the touch half-spread is far below the 1-3 bp markout, and no spread multiplier at the touch can fix that. The only levers are (a) sitting deeper, where fills are fewer and less toxic, (b) being at the front of the queue, (c) faster cancels ahead of moves, (d) a rebate or zero-fee tier, and (e) conditional quoting: only quote when predicted markout is below the half-spread. [inference built on the findings above]
- The bot's ~+2 bps edge at fill against ~-3 bps markout at 5 s on BTC/ETH *spot* is larger in magnitude than Daru's perp numbers (~0.4-0.5 capture, ~0.85-1 drift). That fits wider spreads and slower requoting on Coinbase/Kraken spot, and a 500 ms loop that is about 5x slower than Daru's 100 ms simulator. [inference]
- Glosten-Milgrom intuition, standard and not fetched: the spread a maker must charge equals the expected loss to informed flow. If your fill probability is conditional on informed flow (you get filled exactly when the price is about to move through you), the "edge at fill" is illusory. That is what the negative correlation between fill probability and post-fill return in Albers 2502.18625 shows. [strong conceptual; the GM paper itself was not fetched]

### Gaps
- I did not obtain the Albers et al. Hyperliquid maker-fill paper's own URL and tables; the +0.32/-0.48 bp figures are second-hand via Daru.
- I found no public spot (as opposed to perp) markout study for Coinbase/Kraken BTC/ETH.
- Quote fading (makers cancelling ahead of sweeps) in crypto: I found no direct measurement.

---

## 4. Queue position value, paper-fill realism, large-tick vs small-tick

### Takeaway
On large-tick assets, queue position is worth a fraction of the spread comparable to the spread itself. Being at the back of the queue means higher adverse selection. Paper simulators that assume a fill when price touches your level, or a front-of-queue position, overstate P&L by roughly the 0.8 bp gap seen in crypto.

### Cited Findings
- **Moallemi-Yuan model** [strong]: V(q, delta) = alpha(q)*delta - beta(q), where alpha(q) is fill probability at queue position q, delta is the half-spread, and beta/alpha is the adverse-selection cost. Adverse selection *increases* with queue position, because orders at the back of a long queue fill only against large, informed trades. — [Moallemi & Yuan, 2016 PDF](https://moallemi.com/ciamac/papers/queue-value-2016.pdf); [SSRN 2996221](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=2996221); [slides](http://market-microstructure.institutlouisbachelier.org/uploads/91_7%20MOALLEMI%202014-12-paris-mm-queue-value.pdf)
- **Effect sizes (BAC, large-tick US equity)**: the front-of-queue versus average-queue value difference is about 0.21-0.26 ticks, "comparable to the bid-ask spread". Order value is 0.41 ticks at position 0 and 0.12 ticks at 80k shares (one day), 0.27 to 0.03 ticks (another day). Fill probability at the front is 0.78. Adverse selection is 0.42 ticks at the front and 0.745 ticks deep in the queue. Across 9 stocks, adverse selection averages 0.53-0.89 ticks. — [Moallemi & Yuan](https://moallemi.com/ciamac/papers/queue-value-2016.pdf) [strong]
- **Large vs small tick**: for large-tick assets the spread rarely exceeds one tick and participants compete through queues, so queue position matters. For small-tick assets the spread is many ticks and priority is won by price improvement, so queue value diminishes. — [Moallemi & Yuan](https://moallemi.com/ciamac/papers/queue-value-2016.pdf) [strong]
- **Crypto tick regime**: on Binance BTC-USDT (perp) the quoted spread averages **1.22 ticks** (large-tick behaviour). On Coinbase BTC-USD the quoted spread in ticks is about 150x larger (small-tick). — [price discovery paper](https://figshare.com/ndownloader/files/70624365/1) [strong]
- Bybit's largest coins trade in books one tick wide; a touch quoter earns about half a tick, which on BTC is 0.0124 bp per fill. — [Daru Finance](https://daru.finance/research/crypto-adverse-selection) [moderate]
- A queue simulator that joins the back behind all displayed size and fills only on overflow is "the least favourable assumption short of never filling". — [Daru Finance](https://daru.finance/research/crypto-adverse-selection)

### Inferences
- The bot faces opposite regimes on different venues. Binance BTC/ETH (where the spread is about one tick) is a queue game, and a 500 ms requoter that keeps cancel/replacing resets to the back each time, so it will be adversely selected. Coinbase/Kraken BTC/ETH are small-tick, so price improvement buys priority. There, quoting *inside* the spread at a model fair value is possible, and toxicity is then about stale quotes, not queue position. [inference]
- Paper-fill realism: if the paper engine fills on touch or on trade-through without modelling queue-ahead depletion, the ~+2 bp "edge at fill" is inflated. With real queue modelling, fills shrink and become more toxic (fill selection). The paper results may therefore be optimistic, not pessimistic. [inference, important]
- Avoid needless cancel/replace when the price has not changed (keep priority). That is the cheapest available queue improvement. [inference]

### Gaps
- Huang-Lehalle-Rosenbaum queue-reactive model (2015): not fetched; no numbers.
- Current Binance spot tick sizes for BTCUSDT/ETHUSDT were not verified (check the exchangeInfo PRICE_FILTER directly). The 10-cent tick in the paper refers to the perp.

---

## 5. Inventory management and hedging

### Takeaway
Theory gives a skew that is linear in q, with slope proportional to sigma*sqrt(gamma/(kA)), and hard limits ±Q at which one side is removed. I fetched no primary sources on perp hedging of spot inventory, so this section is thin.

### Cited Findings
- AS reservation price shift: -q*gamma*sigma^2*(T-t), linear in inventory and volatility squared. — [Hummingbot deep dive](https://hummingbot.org/blog/technical-deep-dive-into-the-avellaneda--stoikov-strategy/) / [AS paper](https://people.orie.cornell.edu/sfs33/LimitOrderBook.pdf) [strong]
- GLFT hard bounds: at inventory Q never bid; at -Q never ask. — [arXiv 1105.3115](https://arxiv.org/html/1105.3115v5) [strong]
- Hummingbot adds `order_amount_shape_factor` eta, which decays order size exponentially with distance from target inventory: size = base*exp(-eta*q), with eta = 1/q_decay and q_decay = total inventory / IRA. — [Hummingbot deep dive](https://hummingbot.org/blog/technical-deep-dive-into-the-avellaneda--stoikov-strategy/) [marketing/weak]
- Multi-asset closed-form quoting with correlated inventory risk (relevant to BTC+ETH jointly) is in [arXiv 1810.04383](https://arxiv.org/pdf/1810.04383) [strong]

### Inferences
- Size skew (smaller orders on the inventory-increasing side) complements price skew and costs no edge. [inference]
- BTC and ETH inventories are highly correlated, so inventory risk should be netted across both (the multi-asset GLFT idea) rather than run as two independent linear skews. [inference]

### Gaps
- Hedging spot inventory with perps (basis/funding cost), and cross-venue hedging practice: no source fetched.
- Typical inventory limits used by crypto MMs: no source found.

---

## 6. Practitioner view: what small players can realistically do

### Takeaway
Independent crypto measurements say passive touch quoting on major pairs loses before fees unless you have queue priority, a rebate tier, or a short-horizon signal good enough to filter fills. Academic MM models assume away adverse selection, which is exactly where the money goes.

### Cited Findings
- Commonly cited maker strategies are "highly unprofitable" on Binance BTC perp, and viable ones are contrarian to imbalance. — [arXiv 2502.18625](https://arxiv.org/abs/2502.18625) [strong]
- Whether a maker wins depends on its own fee/rebate schedule: the deep-vs-touch decision flips at about 0.33 and 0.77 bp of rebate. — [Daru Finance](https://daru.finance/research/crypto-adverse-selection) [moderate]
- A single walk-forward result for an alpha signal "should be treated as provisional until it survives a deliberate attempt to break it". OFI needs at least two weeks of single-venue data to detect reliably. — [SSRN 7227998](https://papers.ssrn.com/sol3/Delivery.cfm?abstractid=7227998) [weak-moderate]
- Hummingbot markets AS as calculating "optimal" spreads, but its kappa is effectively backed out from user min/max spreads. — [Hummingbot](https://hummingbot.org/blog/technical-deep-dive-into-the-avellaneda--stoikov-strategy/) [marketing]

### Inferences
- Realistic paths for a small, slow (500 ms, retail-latency) player, ranked by my judgement [weak]: (1) quote deeper than the touch on Binance, or quote only on small-tick venues (Coinbase/Kraken) where spreads are wide in bps; (2) keep queue priority (no gratuitous requotes); (3) condition quoting on predicted markout, pulling or deepening the side that imbalance and the lead-venue perp say will be hit; (4) get to zero or negative maker fees; (5) do not expect a pure fair-value shift to fix a ~1-3 bp markout when the signal's R^2 is about 1%.
- Measurement hygiene: compute markouts from the mid strictly *before* the fill timestamp, and test with clustered intervals across days and coins. The Daru results show month-only clustering over-rejects at 86.7% against a nominal 5%. — [Daru Finance](https://daru.finance/research/crypto-adverse-selection)

### Gaps
- Firm write-ups from Wintermute, GSR, Keyrock, Paradigm and Jump: none fetched, so their claims are not represented.
- Lehalle & Laruelle "Market Microstructure in Practice", Bouchaud et al. "Trades, Quotes and Prices", Hasbrouck: not fetched.

---

## 7. Online parameter adaptation

### Takeaway
Practice is rolling-window or EWMA re-estimation of sigma and of the fill-intensity curve (A, k), with model spreads clamped by min/max bounds. I found little primary documentation beyond Hummingbot.

### Cited Findings
- Hummingbot uses a rolling `volatility_buffer_size` (in seconds) and a `trading_intensity_buffer_size` (200 ticks by default) to re-estimate sigma and (alpha, kappa) continuously. It also uses a volatility-change threshold (`vol_to_spread_multiplier`) that triggers parameter recalculation. — [Hummingbot docs](https://hummingbot.org/strategies/v1-strategies/avellaneda-market-making/); [deep dive](https://hummingbot.org/blog/technical-deep-dive-into-the-avellaneda--stoikov-strategy/) [marketing/weak]
- OFI's price-impact coefficient varies intraday and is inversely proportional to depth, so any OFI to price mapping must be re-scaled by current depth. — [Cont-Kukanov-Stoikov](https://arxiv.org/abs/1011.6402) [strong]
- Binance leadership share rises on volatile, high-volume days. A static lead-lag weight is therefore mis-specified, and the weight should be conditioned on volatility or volume. — [price discovery paper](https://figshare.com/ndownloader/files/70624365/1) [strong]

### Inferences
- A defensible online loop [weak]: sigma from an EWMA of 1 s returns (half-life about 1-5 min); A and k from a log-linear fit of hit rate against distance (window 15-60 min, refit every minute); the OFI coefficient normalised by top-of-book depth; markout EWMA per venue and side as a kill or deepen switch. None of these is novel. The literature suggests the gains come from *where* you quote (depth, queue, venue), not from finer parameter tuning.

### Gaps
- I found no public source documenting how professional crypto MMs update parameters online (proprietary).
