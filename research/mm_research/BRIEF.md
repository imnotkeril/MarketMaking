# Research brief: market making on crypto + quant trading

## Why
Our Rust market-making bot (paper only) is paused. It loses ~1-1.5 bps per fill: edge at the fill ~+2 bps, 5 s markout ~-3 bps (adverse selection). Ten strategy tweaks did nothing beyond noise (0.3 bps). Before more coding the owner wants to learn how market making and quant trading are actually done, and what can make money for a small independent operator.

Full context of the bot: `E:\Main\Dev\Rust\MarketMaking\docs\BOT_SUMMARY.md` (read it first).

Bot in one paragraph: quotes one bid + one ask at the touch on ETH/USDT and BTC/USDT on Binance, Coinbase, Kraken from public WS data; spread = base x regime multiplier, linear inventory skew, 500 ms requote; risk limits and kill switch; paper fills assume we are first in the queue. Retail fee tier (Binance maker ~0, Coinbase/Kraken maker fees > 0), home internet latency (tens of ms), no colocation.

## Questions every research track answers (as far as its sources allow)
1. **Viability**: can a small operator (retail fees, ~10-50 ms latency, $10k-$100k capital) make money market making on crypto? On which venues/instruments: major CEX spot, perps, small caps / long tail, DEX (AMM LP, on-chain order books like Hyperliquid), prediction markets (Polymarket)? Maker rebate / VIP / market-maker programs - what they require.
2. **How pros do it**: quoting models (Avellaneda-Stoikov, Gueant-Lehalle-Fernandez-Tapia, Cartea-Jaimungal), fair value / alpha signals (order book imbalance, microprice, trade flow, lead-lag across venues, funding/basis), inventory management, hedging (perp hedge of spot inventory), queue position, adverse-selection control, how parameters are fitted and adapted online.
3. **Tooling**: open-source MM / HFT frameworks and backtesters (e.g. Hummingbot, hftbacktest, others), what they model (queue, latency, fees), their strategies and default parameters, what users report about results.
4. **Quant trading beyond MM**: which strategy families are realistic for a small operator on crypto (stat-arb, funding/basis carry, cross-exchange arb, trend/momentum, mean reversion, ML on order flow), their typical edge and capacity, and how they are researched and validated (walk-forward, deflated Sharpe, avoiding overfit).
5. **Concrete recommendation for our bot**: given the above, what 3-5 changes or pivots have the best expected value, ordered, with the evidence.

## Output rules
- Write the report in English to the path given in your task. Markdown, <= ~400 lines.
- Structure: TL;DR (10 lines max) -> findings per question -> recommendation for our bot -> sources list.
- Every non-obvious claim has a source link. Mark claims as [strong] (multiple credible sources / data), [weak] (single source / anecdote), [marketing] (vendor or influencer claim without evidence).
- Prefer primary sources: papers, docs, code, exchange fee pages, talks by practitioners. Be skeptical of "I made $X/day" content.
- Do not run any trading code, do not create accounts, do not sign up for anything, do not download and execute code. Reading public pages and repos is fine.
