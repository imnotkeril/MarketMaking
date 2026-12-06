# Sprint S4 summary - platform modules

Goal (docs/VISION.md): skill in market microstructure and market making, not profit. S4 grew the Rust paper MM into a
multi-market research platform: six modules, each with a `research/<module>/REPORT.md` and a panel on the dashboard's
Research page (`/research`, `research_results` table, `GET /api/research/{kind}`). Visual version: `dashboard/public/reports/s4.html (dashboard /research -> Report tab)`. Paper only throughout: public data,
no keys, wallets, orders or transactions.

## What each module taught

| module | question | answer in one line | numbers |
|---|---|---|---|
| S4-H01 honest paper (`s4_honest_paper`) | how optimistic was our paper P&L? | very: real maker fees are the whole gap; queue and latency matter < 0.5 bps for an off-touch quoter | backtest honest ETH -16.0 / BTC -15.0 bps per fill vs optimistic -1.8 / -1.4; live 3.6 h -14.6 / -16.6 vs -3.1 / -1.2 |
| S4-S01 signals (`s4_signals`) | do microstructure signals predict? | yes, statistically; no, economically at retail | Binance book imbalance IC ~0.24 at 1 s, Binance lead IC 0.30-0.35 on Coinbase / Kraken; capture 0.1-0.56 bps vs 7.5-60 bps fees |
| S4-A01 arbitrage (`s4_arbitrage`) | is there cross-exchange / carry money? | not for a retail taker; carry ~ a cash yield | cross gaps 0.3-1.2 bps vs 57-130 bps round trip; zero-fee Kraken lag $30-70/h upper bound; funding carry 1-3.5 % net APR |
| S4-L01 long tail (`s4_longtail`) | do wide spreads on illiquid coins pay? | the spread is real but informed flow takes it back; coin-specific | Gate 28-46 bps spreads, edge 11-23 bps vs 5 s markout -10..-29; only MEME positive at 10 bps fee (+6.6 bps, $9.5 / 3.5 h) |
| S4-P01 Polymarket (`s4_polymarket`) | can liquidity rewards pay a maker? | rewards, not spread, are the income; fills are rare; jump risk unmeasured | $4-18/day per ~$600 two-sided quote on $500-1000/day pools (lower bound), 0-52 prints per market in 3 h |
| S4-D01 DEX (`s4_dex`) | Uniswap v3 LP economics; Hyperliquid MM | LVR is predictable (sigma^2/8), fee share is the hard part; HL majors = Binance majors with smaller fees | full-range LVR 4.4 % vs 4.1 % closed form, fees/LVR ~4 (constant-liquidity upper bound); HL touch -1.5..-2.1 bps pre-fee, net -3 at 1.5 bps |

## Cross-cutting lessons

1. **Fees first.** On every venue the sign of the P&L is set by the fee tier: Binance 7.5 bps turns -1.5 into -15;
   Hyperliquid's 1.5 bps turns -1.6 into -3; Gate's 10 bps kills two of three long-tail coins. A strategy result
   without the real fee is not a result.
2. **Adverse selection scales with the spread.** Wider markets (long tail, thin perps) pay more edge per fill and take
   it back within seconds. Measured markout per coin, not the quoted spread, is the selection criterion.
3. **Third-party money changes the game.** The only positive lines are where someone else pays the maker: Polymarket
   rewards, (in theory) LP fees above LVR, maker rebates. That is where a retail-size maker can be in the black - and
   where the risk is a jump, not the spread.
4. **Simulators lie in specific, testable ways.** Bugs found this sprint were all of the "too optimistic" kind: queue-
   free fills (H01), through-fills larger than the print (L01, fills > market volume), half the Polymarket prints
   ignored (P01), mixed exchange / local clocks (D01: host 2.8 s behind -> prints ahead of the book), pandas 3
   microsecond timestamps. Every sim now has a "fills <= market volume" style sanity check worth making explicit.
5. **Data access is a skill of its own.** Public `l2Book` on Hyperliquid is throttled (bbo is not); historical Uniswap
   liquidity needs an archive node or subgraph key; Polymarket trades arrive on one token only.

## Platform state after S4

- Recorders: Binance / Coinbase / Kraken (bot), Gate.io and Hyperliquid (`md_book` / `md_trades`), Polymarket events
  (jsonl.gz). Research tools under `research/`, shared DB + publish helper `research/common/mmdb.py`.
- Dashboard `/research`: signal IC heatmap + generic panels `honest_paper`, `longtail`, `arbitrage`, `polymarket`, `dex`.
- Paper baseline: honest profile only (optimistic variants stopped); `MM_PAPER_PROFILE=optimistic` kept for comparison.

## Next ideas (pick by skill value)

1. **Polymarket rewards maker, longer and riskier**: multi-day recording, a resolution / news-jump replay, inventory caps
   sized by worst move, per-maker crowd scoring from on-chain fills. Closest thing to a positive strategy found.
2. **Coin screener for long-tail MM**: daily spread / volume / markout per coin on Gate (and MEXC), quote only where the
   measured markout is below the spread minus fee; markout-aware quoting (widen after sweeps).
3. **Uniswap v3 with real liquidity**: Swap / Mint / Burn events (archive access) to measure JIT share and per-block LVR
   with the fee threshold; compare LP ranges against the honest CEX maker.
4. **Hyperliquid fee-tier sensitivity + signals**: S4-S01's Binance lead applied to HL quotes (HL lags Binance?), and
   what tier / rebate makes the touch break even.
5. **Infrastructure**: sync the host clock (2.8 s behind; Rust data-age / latency metrics share it); make the Python
   replay and the Rust paper venue share one fill-rule spec with tests.
