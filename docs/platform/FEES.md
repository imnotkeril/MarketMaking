# Fee and rebate map (F0, checked 2026-12-07)

Input for `config/fees/<venue>.yaml` (BLUEPRINT ADR-P4) and the F1 MM fee-tier matrix (STRATEGIES MM-2).
Units: **bps** (1 bp = 0.01 %). Negative maker = rebate paid to the maker. "Retail" = entry tier, no token discount,
no promo: the honest default for every report. All values were read on 2026-12-07 from the source in the last column
(official page where we could reach it, otherwise a dated secondary source, marked `2nd`). Fee pages change often
(Bybit changed its contract fees today): re-check a venue before using its numbers in a result, and store `checked`
dates in the yaml.

## 1. Summary: what a passive strategy pays

| Venue | Product | Retail maker / taker | Best public tier maker / taker (requirement) | MM / LP program maker | Source |
|---|---|---|---|---|---|
| Binance | Spot | 10 / 10 (7.5 / 7.5 with BNB) | 1.1 / 2.3 (VIP9: >= $4B 30d + 5,500 BNB) | Spot Liquidity Provider Program, rebate for weekly maker share >= 0.05 % (upgraded 2026-11-16; rates not read) | binance.com/en/fee/trading, announcement 2026-11-16 |
| Binance | USD-M perp (USDT) | 2.0 / 5.0 | 0 / 1.7 (VIP9: >= $25B + 5,500 BNB) | Futures LP program exists (not read) | binance.com/en/fee/futureFee |
| Binance | USD-M perp (USDC/USD1) | 0 / 4.0 (promo) | 0 / 0.94 (VIP9) | - | same page; promo "0 maker on U-margined perps" for regular-VIP9 |
| Bybit | Spot | 10 / 10 (VIP0) | VIP5: 4.0 / 5.0 (crypto pairs) | MM1 -0.10 (> $25M 30d), MM2 -0.50 (maker share >= 0.1 %), MM3 -0.75 (>= 1 %) | bybit.com/en/fee/spot, MM program page (2026-10-21) |
| Bybit | Linear perp | 2.0 / 5.5 (VIP0, `2nd`) | Pro1-Pro6 from 2026-12-07: maker 0, taker 2.5 -> 1.25 (Group 1) / 2.5 -> 1.5 (alts), Pro1 >= $100M with > 20 % API volume | Group 1 (BTC/ETH/SOL/XRP): MM1 -0.20, MM2 -0.35, MM3 -0.50; altcoins MM1 -0.20, MM2 -0.40, MM3 -0.60 (weighted maker share >= 0.03 / 0.5 / 1 %, alts weighted 8x) | Bybit announcement 2026-11-29 (effective 2026-12-07) |
| OKX | Spot | 8 / 10 | VIP8: -0.5 / 2.0 (>= $250M assets or >= $1B 30d, `2nd`) | not found publicly | okx.com/fees, bitdegree (2026) `2nd` |
| OKX | Perp (swap) | 2.0 / 5.0 | VIP8: -1.0 / 2.5 (`2nd`) | not found publicly | same |
| Bitget | Spot | 10 / 10 (8 / 8 with BGB) | VIP7: 0 / 3.0 | not found | bitget academy, kevin-wu.org (rechecked 2026-11-03) `2nd` |
| Bitget | Perp | 2.0 / 6.0 | VIP7: 0 / 2.0 | not found | same |
| KuCoin | Spot | 10 / 10 class A, 20 / 20 class B, 30 / 30 class C | VIP tiers (not read) | Spot MM tier A -1.0 / 3.5, tier B -0.6 / 4.5 | kucoin.com/institution/marketMaker; kevin-wu.org `2nd` |
| KuCoin | Perp | 2.0 / 6.0 (all 691 contracts) | - | Futures MM tier B -0.3 / 2.0 | same |
| Gate | Spot | 10 / 10 (9 / 9 with GT) | VIP tiers (not read); per-pair `fee` field in API (screener uses it) | MM program exists (not read) | gate.com/fee |
| Gate | Perp | 2.0 / 5.0 | - | - | gate.com learn article |
| MEXC | Spot | **0 / 5.0** (4.0 with MX), special-rate pairs higher; per-symbol `makerCommission` in API | - | - | mexc.com fee guide (2026-11-13) |
| MEXC | Perp | 0 / 4.0 standard; BTCUSDT 0 / 2.0; "0 Fee Fest" pairs 0 / 0 | - | - | mexc.com/zero-fee, fee guide |
| HTX | Spot | 20 / 20 (Prime 0) | - | - | `2nd` (mexc learn, anytime-capital, 2026-11) |
| HTX | Perp (USDT-M) | 2.0 / 6.0 | - | - | `2nd` |
| Coinbase Advanced | Spot | entry tier by region: US 50 / 90, EU/UK 25 / 50, intl 9 / 10 (tiers start at $10K) | 0 / 5 at the top tiers (Exchange API schedule: $0-10K 40 / 60) | Liquidity program (not read) | coinbase.com blog, help.coinbase.com |
| Kraken Pro | Spot | 25 / 40 (< $10K 30d; tiers by volume or assets-on-platform since 2026-07) | 0 / 8 at top tier | - | kraken.com learn, bitsgap `2nd` |
| Hyperliquid | Perp | 1.5 / 4.5 (< $5M 14d) | tier 6: 0 / 2.4 (> $7B 14d); maker rebates by maker-volume share (values not read); HYPE staking 5-40 % off; growth-mode markets x0.1 | rebate tiers by maker share | hyperliquid.gitbook.io fees, keel.io `2nd` |
| Hyperliquid | Spot | 4.0 / 7.0 (`2nd`), stable pairs x0.2 | - | - | same |
| dYdX v4 | Perp | 1.0 / 5.0 (< $1M 30d) | tier 7: -1.1 / 2.5 (>= $200M); tier 6 -0.7 / 2.5 (>= $100M); staking discounts | - | docs.dydx.xyz rewards page |
| Deribit | Perp / futures | 1.5 / 3.5 (standard) | VIP4 -0.2 / 1.75 ($1B), VIP6-7 -0.4 / 1.4 | - | support.deribit.com Fees |
| Deribit | Options | 3 / 3 bps of underlying, cap 12.5 % of premium | VIP5+: 1 / 1, cap 4.17 % | - | same |
| Deribit | Spot | 0 / 0 on the spot book; routed pairs 2 / 5 | - | - | same |
| Polymarket | Binary CLOB | maker **0**; taker `C x feeRate x p x (1-p)` with feeRate by category (sports 0.05 -> max 1.25 % of payout at p = 0.5) | maker rebates 3-15 % of generated taker fees above $200K 30d maker volume; plus liquidity rewards (pm-bot) | rewards program | startpolymarket fee calculator `2nd`, docs.polymarket.us (Polymarket US: theta 0.0695, 70 % API taker rebate to 2026-12-31) |
| Kalshi | Binary | taker `roundup(M x 0.07 x C x P x (1-P))`, max 1.75 c per contract at P = 0.5; maker `0.0175` coefficient on markets with maker fees (M = 0 unless stated) | - | - | kalshi.com fee schedule PDF (2026-07-07) |

## 2. What this means for the strategies

1. **Rebates exist only behind volume or maker share we will never have in paper.** Bybit MM1 perp needs >= 0.03 %
   weighted maker share; Binance LP needs >= 0.05 % weekly spot maker share; OKX/dYdX/Deribit rebates start at
   $100M-$1B 30-day volume. So the matrix must report three columns per venue: **retail**, **best tier reachable
   without a program** (usually 0 maker), **program rebate** (what-if only).
2. **Zero-maker venues are the realistic MM test bed:** MEXC spot (0 maker on every pair), MEXC BTCUSDT perp
   (0 / 2), Binance USDC/USD1 perps promo (0 / 4), Bitget/Bybit perps at high Pro tiers (0 maker). A passive strategy
   that does not pay at maker = 0 will not pay with a 0.2-0.6 bp rebate either: the rebate is smaller than the
   measured markout (S4-L01: 10-29 bps at 5 s on Gate long tail).
3. **Retail spot fees on US venues are prohibitive** (Coinbase US 50 / 90, Kraken 25 / 40): keep Coinbase/Kraken as
   data sources (price discovery, lead/lag), not as quoting venues.
4. **Prediction markets: makers pay nothing** on Polymarket and on most Kalshi markets; taker fees are largest at
   p = 0.5. Quoting strategies there are fee-free, takers are not.
5. **Perp carry/arb**: taker on both legs dominates (Binance 5 + Bybit 5.5 = 10.5 bps one way at retail); funding at
   0.3-5.1 % APR (S6-ARB) needs months of holding to cover one round trip.

## 3. Config shape (F1)

```yaml
# config/fees/bybit.yaml
venue: bybit_linear
checked: 2026-12-07
source: https://announcements.bybit.com/en/article/new-fee-structure-rpi-phase-out-passive-liquidity-protection-plan--arta469efa4263c/
groups:                       # symbol groups, venue-specific
  group1: [BTCUSDT, ETHUSDT, SOLUSDT, XRPUSDT]
  altcoin: "*"
tiers:
  - { id: retail, maker_bps: 2.0,  taker_bps: 5.5 }
  - { id: pro1,   maker_bps: 0.0,  taker_bps: 2.5, requirement: ">= $100M 30d, API > 20 %" }
  - { id: mm1,    maker_bps: { group1: -0.20, altcoin: -0.20 }, taker_from: pro1, requirement: "weighted maker share >= 0.03 %" }
  - { id: mm3,    maker_bps: { group1: -0.50, altcoin: -0.60 }, taker_from: pro1, requirement: "weighted maker share >= 1 %" }
```

Formula venues (Polymarket, Kalshi) get a `fee_fn` key (`binary_pq` with `coef`, `multiplier`, `rounding`) instead of
bps numbers.

## 4. Gaps to fill in F1

- Read the official tier tables we only have from secondary sources: OKX, Bitget, HTX, Kraken, Hyperliquid maker
  rebate tiers, Bybit VIP perps.
- Binance Spot LP and Futures LP rebate rates, Gate and OKX MM programs, Coinbase liquidity program (pages exist, rates
  not read).
- Per-symbol overrides from the APIs: MEXC `makerCommission`, Gate pair `fee`, Binance `commissionRate` endpoints
  (need keys: use published tables instead), Bybit symbol groups via API.
