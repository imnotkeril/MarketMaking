# Owner archive inventory: "Трейдинг и крипта"

Source: `E:/Main/Main/Папки/Трейдинг и крипта/` (40 GB, read-only pass). Written for the platform plan (venues / data /
strategy runtime / manual terminal / research lab). English; the owner's folder names stay in Russian where useful.

Safety notes (nothing below was copied):
- `Полезное/API Ключи ТТ байбит.txt`, `Полезное/API Ключи ТТ бинанс.txt`: contain exchange API credentials. Not opened.
- `Полезное/ФЕРМА.xlsx`: airdrop multi-account farm tracker with e-mail logins, passwords, tokens, wallet seeds. Not copied.
- `Полезное/Непонятные файлы.../*.cscalp.license.dat`: terminal licence files. Not opened.
- `Настройки.../Шаблоны сишки/*.scs` (CScalp backups): contain a `BinanceDispatcher` settings blob, probably keys. Only
  `HotKeys.xml`, `UserInterface.xml`, `MVS/*_Settings.xml`, `ChartsSettings.json` were read.
- `Полезное/Hack.zip`: untrusted archive, not opened. `Порфтель CRYPTUS.xlsx`, `INvestment/*`: personal portfolio
  figures, summarised structurally only.
- Course videos (39 GB) and slide decks were NOT transcribed; only titles/structure are listed in section E.

---------------------------------------------------------------------------------------------------------------------

## A. Map of the archive

| Folder | Size | What it is |
|---|---|---|
| `Trading Courses/` | 39 GB | Bought/downloaded courses (videos + PDFs). Detail in section E. |
| `ETH BEBE/` | 443 MB | Owner-produced educational content for a crypto community: PPTX lesson decks (intro to crypto, wallets, taxes, scams, trading basics, NFT), audio, logos, partnership docs. Content-production material, not trading tooling. |
| `Плюшки, пдф и тд/` | 129 MB | Trading study PDFs/screenshots: Smart Money (402 p), ICT Silver Bullet, a Sancho/DT mentorship (248 p), cumulative-delta cheat sheet, cluster formations, "Trading in the Zone", an ATAS webinar deck, and a hand-made delta strategy with a flowchart. |
| `Чужие ТС/` | 46 MB | Other people's trading systems: a scalping breakout/density system (docx), 9 scalping PDFs ("ТС СКАЛЬП 2"), a Notion export of footprint/cluster strategies ("VA..."), entry-point descriptions with annotated screenshots (TMM journal exports). |
| `Настройки, шаблоны и тд/` | 28 MB | **Terminal configs**: ATAS workspace + 17 chart templates, CScalp (6 backups), Tiger.Trade-family templates (Vataga/Tiger), SpreadFighter workspaces (4 JSON). Most valuable folder for the terminal layer. |
| `Индикаторы атас/` | 1.1 MB | 22 third-party ATAS indicator DLLs (names only used). |
| `всякие приколы для крипты/` | 3.9 MB | Working sheets: a personal system sheet ("ТС Виктор Витальевич"), strategy card, 2 mind maps (density bounces, level breakouts), crypto portfolio sheet, rotation example, airdrop/abuse sheets, ChatGPT prompt docx. |
| `Полезное/` | 6.4 MB | Calculators (risk, volume), resources list, farm tracker, credentials (see safety notes). |
| `INvestment/` | 2.7 MB | Stock/FX side: watch lists (170+ tickers), portfolio, RUB/USD rebalancing calculators, 8 TradingView Pine yield-curve scripts (US, DE, JP, UK, CA, AU, NZ, CH). |
| `PDF файлы/` | 70 MB | Finance/quant cheat sheets, options primer (163 p, RU), a market-making microstructure paper (Wah/Wright/Wellman), psychology (tilt, regrets, discipline), Python-for-quant list, Naval book. |

Course sub-folders (all under `Trading Courses/`): Dark Trader 4th stream (2023, 40 videos), CryptoMentors screenshots
(ТС built from it, 36 images), Quant School (5 PDF modules, Zorro/MT4), VXX "Croc Trade" options (11 videos + PDF, two
copies), Klevtsov "Грамотный трейдинг" 2024 (arbitrage), Kubyshkin macroeconomics (20+ videos), Cheremushkin bonds (24
videos), `Ончейн.mp4` (553 MB), `Опционы (ОБУЧЕНИЕ).pdf` (duplicate of the one in `PDF файлы/`).

---------------------------------------------------------------------------------------------------------------------

## B. The owner's actual workflow, inferred

### B1. Core: crypto USDT-perp scalping/intraday on Binance Futures with an order-flow terminal
Evidence: ATAS templates are named `BTC FUT BINANCE M5/H1/H4/D1/W1/1M`, `ALT FUT BINANCE M5/H1`, `TIck chart scalp`
(144-tick chart); CScalp backups hold per-symbol DOM settings for ~1,500 Binance spot/futures symbols and a Binance
dispatcher; SpreadFighter workspaces are on Binance-style USDT pairs. Workspace uses ATAS 5.8.

### B2. Terminals used (all read-only config evidence)
| Terminal | Evidence | Role |
|---|---|---|
| **ATAS** (v5.8) | `Workspace.ws`, 17 `.cst/.cts` chart templates, 22 DLL indicators, Gerasimov ATAS webinar | Main analysis terminal: footprint/cluster, volume profile, delta, OI, liquidations, big trades. M5 is the working timeframe; H1/H4/D1/W1 for context. |
| **CScalp** | 6 `.scs` backups ("KERIL DAY/NIGHT/GRAY/FULL ..."), licence files | Fast scalping execution: DOM ("stakan"), tick panel, cluster panel, hotkey trading. |
| **Tiger.Trade / Vataga (PropTrader family)** | `.ttc`, `.vtc`, DOM + chart theme XML, "стакан тайгер спот/фьюч" | Alternative DOM/cluster terminals, spot and futures layouts. |
| **SpreadFighter** | 4 JSON workspaces (`Scalp`, `Scalp 2`, `Market Data`, `Watchlist`) | Screener/market-data workspaces: grids of 3-6 charts (1/5/15/60m), tape, big-trades filters, order panel. Course module also teaches its spread/arbitrage scanner. |
| TradingView | rulers used to compute stops (system docx), yield-curve Pine scripts, `Ресурсы` list | Level drawing, stop distance measurement, macro charts. |
| TMM journal | `TMM-trade-*.png` exports in scalping folders; `Ресурсы` rates it #1 journal | Trade diary. |
| Others rated in `Ресурсы для трейдинга.xlsx` | QuanTower, Bookmap, TradingLite, TensorCharts, MobCharts (heatmaps); Coinalyze, Hyblock, KingFisher (liquidation maps); ScalpStation/Muunship/Liner/ScalpLive (density and pump screeners) | Reference list of what a pro scalper's stack includes. |

### B3. Markets and timeframes
- Markets: Binance USDT-M perps (BTC, ETH, majors, a long tail of alts incl. 1000x tickers) plus Binance spot for
  spot/perp divergence checks; secondary exchanges Bybit, Bitget, MEXC, Gate, KuCoin, Huobi (resource list). Side
  interests: US/RU stocks and bonds (INvestment), FX (Quant School, Dark Trader), VIX options (Croc), prop-firm FX.
- Timeframes: M5 dominant, M1 and 144-tick for entries; H1/H4/D1/W1 for levels (ATAS templates, SpreadFighter
  1/5/15/60). Data cycles in Tiger: 5/15/30 s, 1/5/15/30 m, 1/4 h, 1 d.
- Typical size: 5-6x leverage on alts, 20-30x BTC/ETH (system docx); position built in 2-5 limit clips.

### B4. Workflow (reconstructed)
1. Screen (SpreadFighter / limit-order screeners / pump-dump screeners) for active coins, >= $200M volume, "twitchy"
   DOM, plus BTC context.
2. Mark levels (hourly levels with 2+ touches, cascades 0.2-0.5% apart, round numbers) in TradingView/ATAS; watch
   "проторговка" (consolidation) of 1-3 h before a level.
3. In the terminal: read the DOM for density (large resting orders) versus average 5-minute passing volume, tape
   (prints speed, big prints, spoofing), clusters (Cluster Search / imbalances), OI, delta/CVD, liquidation context.
4. Enter by hotkey with limit orders, fixed stop (placed behind density), take profit in parts, record in TMM journal,
   weekly self-review, daily loss/profit caps (5-7% / 10-15% of deposit).

---------------------------------------------------------------------------------------------------------------------

## C. Feature requirements for the manual terminal (derived from the configs)

### C1. Layout and workspace
- Multi-window docking workspace saved/restored as named layouts: "Scalp", "Market data", "Watchlist", day/night/gray
  themes (3 light/dark CScalp skins, Tiger chart and DOM themes).
- Color-linked widgets: widgets in a layout share one symbol via a color group (SpreadFighter `colorMap`), so changing
  the ticker on one retargets all linked charts, DOM, tape.
- Grid presets: 6 charts on one symbol at 1m/5m/15m/60m (SpreadFighter `Scalp 2`, `Watchlist`); chart + DOM + tape +
  big-trades + order panel on one screen (`Scalp`).
- Per-symbol saved settings (CScalp keeps a settings file per symbol: DOM steps, thresholds, work amounts).
- "Simple mode" mini chart (CScalp: `OnlySimpleMode`, small floating window), always-on-top toolbar that auto-hides.
- Templates by timeframe/instrument family (BTC per timeframe, ALT per timeframe, Tick-scalp, M5 "BID x ASK").

### C2. DOM ladder ("stakan")
Every item is a real setting in CScalp/Tiger XML:
- Price aggregation (step) with hotkeys to increase/decrease and a mode toggle; spread centering; turbo scroll;
  auto-scroll; row height; panel width.
- Big / huge size thresholds per symbol with colors ("BigAmount", "HugeAmount", `QuoteBigVolume1/2`), "fat/slim
  levels" factors, optional sound alerts on big sizes.
- Iceberg detection (min suspected size, multiplier) and display (`QuoteIcebergColor`).
- Ruler (distance in points/percent/ticks), spread lines, bid/offer sum columns, best bid/ask highlight.
- Horizontal volume histogram at price (`HorVolBuy/Sell`), volume-at-price window, "volume switch".
- Order markers on the ladder: limit orders, stop orders, SL/TP/stop-take markers, break-even level, position entry
  point and live PnL ("DomProfit/DomLoss", `ShowProfitType`, `PnlType`).
- User price levels and signal price levels (hotkeys set/clear; alert when price reaches them).
- Hint colors for buy/sell/cancel actions under the mouse; "mouse-button hints".
- Embedded cluster panel and tick panel next to the ladder (CScalp `CLUSTER_PANEL`, `TICK_PANEL`).

### C3. Trading actions and hotkeys (CScalp default+custom map, Tiger map)
Required order verbs, all single-key:
- Limit buy/sell at best bid/ask (A/S), buy/sell market (T/Y), reverse position by market (R), close position by
  market (Ctrl / D), cancel all orders (Space), cancel all stop orders (Right Alt), cancel bot orders/bot stops (F/B),
  send next order as "close" / "close-hold" (Left Alt / Z), place stop (V), stop-or-take (C), release trade logic (Q),
  best-amount-by-market (X).
- Work-amount presets 1-5 on keys 1-5 (e.g. 5 ladder sizes, in coin or money mode); "increase/decrease position
  size" (Tiger Left/Right).
- Limit offsets (ticks or percent), SL/TP as ticks / percent / range / size-based, server-side stop orders vs local
  stop logic, "throw limit to" slippage range for stop-limits, averaging method FIFO.
- Mouse trading: left/right click on ladder places buy/sell limit, with an optional order-entry window and confirm
  buttons (buy/sell limit, buy/sell market, cancel bids/asks buttons).
- Chart-side hotkeys: draw horizontal line/ray (F3/F1), copy/paste/delete objects, lock all objects, magnet modes.
- Panels hotkeys: F1 financial result, F2 trades, F4 settings, F5 notifications, watchlist.
- Paper only for us; the hotkey layer must hit the paper execution engine first (live stays gated).

### C4. Order-flow chart (ATAS/Tiger/CScalp clusters)
- Footprint (cluster) bars with modes: volume, delta, bid x ask; cell layouts: volume histogram, full row, delta
  histogram; text shows volume / delta / bid x ask; POC and max-volume marker; value area (70% default) with colors.
- Imbalance highlighting: ratio (default 150%), minimum difference, volume filter, "stacked imbalance" indicator.
- Per-bar delta and cumulative delta (candles-type CVD used in the owner's own delta strategy, line mode).
- Bid/ask delta per bar, delta sum, volume sum, time label, direction marker, "ignore zero values".
- Cluster Search (volume filters 1/5/10/20%, delta filters 1/5%) and the owner's most-used indicator "Ultimate Cluster
  Search" (17 of 18 templates): find bars whose volume/delta is in the top percentile of the last N days
  (`Days: 20`), by candle direction, price location, min/max average trade, time-of-day filter.
- Big Trades bubbles (min/max volume, time filter, ellipse sizing, alerts) and "Bars Pattern".
- Volume profile / market profile: daily and custom-period profile, TPO and volume modes, value area, POC extension
  (`CustomHistogramm` in 60 of 60 profile objects), profile on the right of chart, gradient fill.
- Dynamic levels ("DynamicLevels", user-level robot), DOM levels on chart, liquidity prediction ("LiqPrediction"),
  open interest indicator, bar timer, delta, imbalance zones, "reversal cluster search", swing buy/sell levels,
  volatility channel, flat finder, market-profile assistant (from the DLL list, names only).
- Tick chart (144 ticks) and range chart (10-range bars used in the cum-delta strategy), seconds-based bars (5/15/30 s).
- Overlay of own trades (executions, entry point, SL/TP, position size, PnL) on the chart; drawing position tool with
  account size and risk percent (`DrawingPosition` object; used 45 times: risk/reward tool).
- Drawing tools: horizontal line/ray, rectangle, ellipse/circle, channel, Fibonacci retracement, text, alerts per
  object, templates per symbol (`ChartObjects_<symbol>_Binance_Fut.xml`, ~hundreds of symbols saved).
- Price alerts with file/sound, approximation filter, repetitive-alert filter.

### C5. Heatmap and liquidity tools (named in the resources sheet, not in configs)
Liquidity heatmap (Bookmap/QuanTower/TradingLite/TensorCharts style), resting-order history, liquidation map and
levels, OI + funding + delta per symbol (Velo/Coinalyze style), cross-exchange order-book aggregation (ClusterBTC).

### C6. Tape (time and sales)
Prints with minimum-size filter (SpreadFighter `volumeFilter` 100k-150k USD), aggregation of ticks, tape speed
indicator (used in the delta strategy), big-print highlights, buy/sell coloring, "spoofing" visibility (DOM entries
that appear and vanish). Required for the owner's rules ("tape speeds up and becomes dense", "big prints in support").

### C7. Screeners / market data (SpreadFighter-style widgets)
- Limit-order (density) screener: coins whose DOM has an outsized resting order relative to average volume, distance
  to price, age of the order, touched-count.
- Activity screener: pumps/dumps, NATR, volume, funding, OI changes (their `Test Screener` shows NATR, VOL, funding, OI).
- Top movers by day/week/month/year, sortable (`timeFrameFilter`, `sortBy: vol`), watchlist with favorites tab.
- Spread/arbitrage scanner (ties into S6 arb monitor), funding-rate table.

### C8. Risk and journaling (calculators in `Полезное`)
- Position-size calculator: deposit, leverage, risk %, entry, TP, SL -> size, SL loss, TP gain, RR (per-coin sheets).
- Volume calculator: size needed to "fill" an illiquid coin's DOM in coin and USD for spot and futures.
- Daily loss/profit limits that lock the terminal (owner: loss 5-7%, profit 10-15% of deposit), "close terminal after
  daily drawdown" rule (psychology sheet), trade journal with weekly review (tag by setup, screenshot, entry/exit
  reasons). A built-in journal replaces TMM for paper trades.
- Emotion log (IF/THEN rules, "what happened / what could I do better") as an optional note per trade.

### Top ten, ranked
1. DOM ladder with density/iceberg/big-size markers and mouse+hotkey order entry.
2. Footprint with delta, imbalances, POC/VA, Cluster Search-style anomaly finder.
3. Tape with speed, size filters and spoof visibility.
4. Cumulative delta, OI, volume profile (daily/custom), levels.
5. Multi-chart color-linked workspaces with saved layouts.
6. Density/activity screeners and liquidation/heatmap data.
7. Risk calculator + daily limits + position tool on chart.
8. Per-symbol saved settings and drawing objects.
9. Alerts (price/level/density/big print).
10. Built-in journal.

---------------------------------------------------------------------------------------------------------------------

## D. Strategies and systems described (could become platform plugins?)

Legend: **Data** = what the engine needs. **Plugin?** = fit to the strategy-runtime layer. Many of these are discretionary
(need a human reading the DOM); those become **signal/alert/assist plugins** inside the terminal, not autonomous bots.

### D1. "Density bounce" (отскок от плотности): owner mind map + sheet `ТС Виктор Витальевич`
Rules: enter with 2-3 limit orders within 0.1-0.2% of a large, long-standing, visible resting order (ideally on a round
number, touched <= 2-3 times, approached sharply); stop right behind the density; scale out at 0.5-0.7%; exit if tape
activity spikes before the density, it starts being eaten, or price compresses under it. Size classes: GIANT (3 units),
SMALL (1-2). "Truth factors": appeared before, stands early, round number, does not pull on touch.
Data: L2 order book with resting-order age and size vs average traded volume, tape, level/round-number map, BTC context.
Plugin?: **Yes, as a signal + semi-auto plugin.** Density score (size/avg 5-min volume, age, touch-count) is
computable; entry/exit by rules is mechanical. Fits the "bots as plugins" model and the S4 lessons (markout, fees),
because it is a taker/maker hybrid on thin alts: it must pass the same honest-fee and markout tests as everything else.

### D2. Breakout system (ПУ, "Pump Flat Breakout", 15M classic, 1H+)
Rules (system docx + mind map + sheet): trade only breakouts after 1-3 h consolidation; levels cascaded 0.2-0.5% or 2+
touches; coin volume >= $200M and active; take the breakout either as limit at the level or on density being eaten
(entry when density is 1/2-1/3 left); stop 0.2-0.3% alts, 0.08-0.10% BTC/ETH; exit by limit at computed potential;
instant exit if no impulse after entry; skip if futures level looks nice but spot disagrees. Sub-variants: Pump flat
breakout 10 units/3 units, 15M classic, local level on a "coin in play", 1H+ strong levels, "Алын", "Пролив" (BTC-led).
Filters: tape accelerates before the level, big prints in support, spoofing in support, ATR/NATR of approach, volume of
the 5-min cluster, BTC pattern.
Data: trades, L2, klines multi-timeframe, ATR/NATR, volume ranking, BTC correlation.
Plugin?: **Yes** as a rules-based entry-signal plugin (levels + consolidation detector + volume/tape confirmation),
scored backtestable on recorded L2+trades. Open question: fees (S4 lesson 1) vs breakout size 0.5-1%: viable only with
maker exits.

### D3. "Knife" (НОЖ) / "Заточка" / "Пружинка" volatility-collection setups
Sharp price dislocation: >7% impulse on 1-minute, spread gap and DOM lag, tape slows, large prints into resistance;
build 1/4 leverage, partial exits at 5-minute close and on tape rounding. "Spring": breakout of a density in the
opposite direction after a >2x 1-minute move. Fully discretionary/tape-driven.
Plugin?: **Alert/assist only** (detect dislocation + spread gap + tape stall), not autonomous.

### D4. False-breakout / "закол" (volume) and "переставляш" / "покупаш" (iceberg-like size following)
Rules: stab above a level on above-average volume with volume in cluster near the extreme; enter after candle closes
back inside; target the other side of the range, >= 3R; stop behind the cluster extreme (+VA width if far).
"Подставляш/Покупаш": same-size lots repeating in short intervals, moving size in DOM; follow with <= 1.5x leverage
clips and stop behind the size.
Data: footprint clusters, tape, L2 with order-modification events (replace/cancel history).
Plugin?: partially. False-breakout detector is rule-based (**Yes**); the size-follower needs order-level L2 events
(Binance depth diff stream gives size changes, not order ids; reliable iceberg detection is limited).

### D5. Level scalping entries (Чужие ТС / "Описание точек для входа")
Shorts: spike into round number with density; hourly lows with 3-4 touches after a run; liquidation climaxes on pumps
(scale in tiny clips, stop to break-even); strong hourly retest. Longs: ordinary triangle, mini-triangle in highs of an
active coin, density-clearing on round numbers, Fibonacci pull-backs (3rd level, 0.6-0.65). Always a mechanical stop.
Plugin?: **Partially.** Round-number/level/impulse/liquidation features are computable signals; pattern shapes
(triangles) are weaker. Best as scanner presets.

### D6. Market-inefficiency strategies (Scalping TC 2, 9 PDFs)
Topics: "inefficiency" = discrepancy between correlated instruments (futures/spot, leader/follower), density
re-placement (large order re-quoted 3-5 times near spread), entries from density on futures (range 1-10 points,
stop 0.1-0.2%), bounces vs breakouts factors, potential estimation (volatility phase, vertical volumes), trade plan
checklist. Data: spot + futures L2 and tape in parallel, correlation to leader (BTC).
Plugin?: **Yes** for the spot/perp divergence and density re-quote detectors; ties to existing S4 findings
(signals IC, Binance lead). Note S4 measured that lead/lag edge is below retail fees; plugin must re-test.

### D7. Footprint/cluster strategies (Notion "VA ... из менторсов", 17+10+17 pages; `Плюшки`)
Topic list: balance strategies (trade in balance, false breakout in balance, return to balance), trend strategies
(preventive breakout, retest), exhaustion and absorption, imbalance + POC shift, Cluster Search presets (volume filters
1/5/10/20%, delta filters 1/5%, positioning, absorption), "ТВХ" (trade entry conditions list). Mind-map flow: background
(trend/balance) -> pattern (BOS, retest, cluster) -> signal (delta control capture, cluster with max imbalance) ->
confirmation. Cumulative-delta divergence ("balance skew") is spelled out (below, D8).
Data: footprint bars with bid/ask per price, value areas/profile, CVD, structure levels.
Plugin?: **Yes** as detectors (absorption, exhaustion, imbalance stack, POC shift, CVD divergence) feeding the terminal
and strategy runtime; backtestable on recorded trades.

### D8. Cumulative-delta divergence flowchart (hand-made, `Плюшки/Стратегия какого-то чувака`)
Rules (from the flowchart): BTCUSDT Binance Futures, 10-range chart, CVD (candle type) with lines drawn from
extremes; wait for a second approach to a level after a bounce. "Balance skew": price returns to the old low while
CVD sits far below its previous low -> look for longs (mirror for shorts: price returns to the old high while CVD
is far above its previous high -> shorts); otherwise skip. Stop just beyond the previous extreme (the chart text is
ambiguous on the exact side); stop to break-even once the move covers fees; take profit in thirds: +0.3% for 1/3,
second third at 3 risks, remainder "to the end".
Data: tick trades with aggressor side, range bars, CVD. Plugin?: **Yes, easiest to automate and backtest** (clean rules,
single market, only trades + candles needed).

### D9. Smart Money / ICT / SMC (`Smart Money Concept.pdf`, Sancho/DT, Dark Trader, CryptoMentors, ICT Silver Bullet, Asian protection)
Topics: market structure/BOS/CHoCH, liquidity pools and raids, imbalance/FVG, premium/discount/OTE, order blocks,
sessions and kill zones (NY 3-4, 10-11, 14-15), HTF bias. Rules-based pieces (FVG, session highs/lows, liquidity raids)
are computable; narrative/bias is discretionary.
Plugin?: partial. FVG/sweep/session detectors as chart overlays (**terminal indicators**); full systems stay discretionary.

### D10. Arbitrage / spread (Klevtsov + SpreadFighter lessons, `s4_arbitrage`, S6 arb monitor)
Topics: cross-exchange spread, synthetic pairs, funding-rate arbitrage, statistical arbitrage on crypto, MOEX
"ТАТки" (RU), FX arbitrage. Data: multi-venue L1/L2, funding, borrow.
Plugin?: **Yes** (funding carry, stat-arb pairs) but S4-A01 already found carry ~ cash yield and cross gaps below fees,
so only as research-lab experiments, not as expected-profit plugins.

### D11. Options: VXX "Croc Trade" and basic options course
Croc: systematic VIX-regime strategy using short put verticals (5 short put verticals, ~10-delta, VXX) with position
management by VIX futures structure. Basic course: option pricing, hedging, covered call/put, straddle/strangle,
vertical spreads, Greeks. Data: option chains, IV surface, VIX futures curve. Plugin?: **Later layer only**
(options module, owner mentioned "maybe options"); needs a venue with options data (Deribit/Binance options) rather
than US equity options.

### D12. Quant School (seasonality), macro and portfolio sheets
Intraday FX seasonality with volatility and momentum filters (Zorro on MT4). Macro course (cycles, yield curves, VIX)
and bond course feed the INvestment side (rebalancing calculators, yield-curve Pine scripts). Not crypto.
Plugin?: seasonality could be a **research-lab** study on crypto (hour-of-day effect); the rest is out of scope.

### D13. Rotation example (`Пример переливы.xlsx`)
"Type 1: growth-flat" phases: capital moves between BTC (flat) and ETH (growth) pairs, tracking units and value. Simple
rotation/relative-strength idea; **plugin-worthy as a pairs/rotation bot template**, low priority.

### Plugin priority from the archive
1. Cumulative-delta divergence (D8): simplest, clean data, good first manual+auto example.
2. Density bounce / density score (D1) and breakout (D2): the owner's real edge claims; backtest with honest fees.
3. Cluster/footprint detectors (D7): shared by terminal and strategies.
4. False-breakout detector (D4), spot-futures divergence (D6).
5. Funding/arb (D10): research-lab experiments only.

---------------------------------------------------------------------------------------------------------------------

## E. Courses (topics only; content not reproduced)

| Course | Topics, one line each |
|---|---|
| Dark Trader, 4th stream (2023), 40 videos | Market structure, ranges, liquidity, imbalances, Fibonacci premium/discount, sponsored candles, entry types and POI, bias vision (guest lessons), brokers, candlesticks, position sizing, risk/reward, liquidity raids, take-profit, timing, trading plan, TradingView/MetaTrader overview, prop-firm reviews, backtesting, 11 recorded streams (Smart Money/ICT style). |
| CryptoMentors (screenshots) | Value-area/balance trading, macro-structure and profile-based decision zones, inducement; origin of the owner's cluster/balance system. |
| Quant School (5 PDFs) | Retail failure modes, effects map (risk premia vs anomalies), Zorro install, intraday FX seasonality with filters, live deployment on MT4/VPS. |
| Croc Trade, VXX options (11 videos + PDF) | Volatility vs stock trading, VIX futures structure, instruments, short put vertical strategy and position management. |
| Klevtsov "Грамотный трейдинг" 2024 | Market themes and inefficiencies, arbitrage, funding arbitrage, crypto inefficiencies via SpreadFighter, US stock themes, stat-arb in crypto, MOEX arbitrage, FX arbitrage, guest talks. |
| Kubyshkin macroeconomics | Secular and business cycles, leading/lagging/monetary indicators, investing by cycle phase, links between Treasuries, USD, commodities, gold, credit, S&P, VIX. |
| Cheremushkin bonds 2024 | Bond basics, coupons, yields, indices, risk, central bank rates, debt load, strategies, portfolio building, terminals (Quik, Tinkoff, IBKR), US treasuries/corporates/ETFs, taxes, on-chain bonds. |
| `Ончейн.mp4` | One on-chain analysis video (not inspected). |
| `Опционы (ОБУЧЕНИЕ).pdf` (163 p, RU) | What options are, pricing, hedge for stocks, covered put/call, straddle/strangle, vertical spreads, Greeks. |
| `Плюшки` PDFs | Smart Money Concept book (402 p), Sancho/DT mentorship (248 p), ICT Silver Bullet daily setup, Asian-range protection essay, cumulative-delta cheat sheet, "Trading in the Zone" (psychology), ATAS webinar deck. |
| `PDF файлы` | Finance formula/ratio sheets, depreciation, operating leverage, ChatGPT for finance (scanned), Python libraries for quants, tilt/regret/discipline psychology, Naval, and the Wah/Wright/Wellman paper on welfare effects of market making in continuous double auctions (directly relevant to the MM project). |
| ETH BEBE (owner-authored) | Lesson decks: crypto basics, deposits/withdrawals, wallets, taxes, token sales, scams, trading intro/terminology/market mechanics/trading types/myths, NFT lessons. Not trading tooling. |

---------------------------------------------------------------------------------------------------------------------

## F. Spreadsheets: what they track and whether the platform should replace them

| File | Tracks | Verdict |
|---|---|---|
| `Полезное/Калькулятор для соблюдения рисков.xlsx` (sheets BTCUSDT, ETHUSDT) | Deposit, leverage, risk %, entry, TP, SL -> position size, SL loss, TP gain, RR | **Replace**: terminal position-size panel and chart position tool. |
| `Полезное/КАЛЬКУЛЯТОР ОБЪЕМА.xlsx` | Dollar amount -> coins on futures/spot for illiquid names, "fill" ladder | **Replace**: order-size helper inside the DOM (money vs coin mode). |
| `Полезное/Ресурсы для трейдинга.xlsx` | Ranked list of exchanges, journals, terminals, heatmaps, liquidation maps, screeners (~90 rows), macro, VPS/proxy, Telegram | **Keep as reference**; it is the requirements checklist for sections C5-C7. |
| `всякие приколы/ТС Виктор Витальевич.xlsx` | Personal rule book per setup: entry bases, position build, exits, psychology IF/THEN, deposit 16k risk tiers | **Replace partly**: a strategy-spec + journal per setup, checklist before trade; psychology stays a note. |
| `всякие приколы/Копия Трейдинг.xlsx` | One strategy card ("bounce from level", "slope breakout") with entry/exit rules | **Replace**: strategy spec template. |
| `всякие приколы/Порфтель CRYPTUS.xlsx` | Crypto portfolio: coin, price, qty, avg price, cost, PnL % | **Replace** (paper portfolio/PnL view) if the owner wants a spot holdings tracker. |
| `всякие приколы/Пример переливы.xlsx` | Rotation phases BTC/ETH with units/values | **Research lab** example (rotation study). |
| `всякие приколы/ИИ в крипте.xlsx`, `АБУЗ.xlsx` | Where AI helps (research, ambassador programs, tokensales, NFT), anti-detect browser and tooling comparison | **Out of scope** (airdrop/ambassador work). |
| `Полезное/ФЕРМА.xlsx` | Airdrop farm accounts with credentials | **Out of scope; contains credentials, not copied.** Strongly recommend moving it out of an unencrypted folder. |
| `INvestment/Watch List*.xlsx`, `Портфель 1.xlsx`, `Калькулятор ребалансировки RUB/USD.xlsx` | Stock watch lists (170-199 tickers, fundamentals tabs), portfolio, buys/sells/dividends, RUB/USD rebalancing to target weights | **Out of scope** for the crypto terminal; later possible portfolio-risk module. |
| `INvestment/Формулы для кривых доходностей ТВ/*.txt` | 8 TradingView Pine yield-curve indicators | **Out of scope** (macro). |

---------------------------------------------------------------------------------------------------------------------

## G. Implications for the 5-layer plan

- **Venues**: Binance USDT-M perps + spot is the owner's home; Bybit/Bitget/MEXC/Gate secondary. Perps are required
  (not only spot) because every template is FUT. Binance data needed beyond L2: aggTrades with aggressor flag, depth
  diffs, OI history, funding, liquidation stream (`forceOrder`).
- **Data**: footprint needs tick-level aggressor trades per price; heatmap needs L2 history; Cluster Search needs a
  20-day rolling per-bar volume/delta distribution; OI and liquidations are explicit in templates.
- **Manual terminal**: this inventory defines it; the DOM + footprint + tape + hotkeys + saved layouts are the core, built
  on the existing Next.js dashboard with WS msgpack (heatmap and DOM are high-rate; consider canvas/WebGL).
- **Strategy runtime**: highest-value rule-based plugins are CVD divergence, density bounce, level breakout, cluster
  detectors, false breakout; all need an "honest fee" gate from day one (S4 lesson 1).
- **Research lab**: seasonality, rotation, funding/arb, and the Wah et al. MM paper fit the existing `research/` flow.
- Risk rules the owner already imposes (daily loss 5-7%, profit lock 10-15%, leverage caps 5-6x alts / 20-30x BTC-ETH,
  stop 0.2-0.3% alts / 0.08-0.10% BTC-ETH) should be encoded as default risk-engine limits in paper mode.

Not inspected (deliberately or for size): all `.mp4`, `ETH BEBE` decks, `Smart Money Concept.pdf` and Sancho PDF beyond
page 1, scanned PDFs without a text layer (`ChatGPT for Finance`, `Добро пожаловать в тильт`), 22 ATAS DLLs (names only),
`.ttc` Tiger binaries beyond their theme XML, screenshots beyond samples.
