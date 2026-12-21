# MM-R01 - public MM / LP program terms vs the BIG-05 gap (2026-12-21)

**Verdict: no public program closes the gap for a small account. None is reachable AND enough.**
The best published *spot* maker rebate is **0.75-0.8 bps** (Binance, Bybit, Gate); KuCoin tier S says **1.2 bps** but gives no entry
threshold and is for "institutions". BIG-05 needs **> 1.2 bps at $10k deposit, > 2.0-2.5 bps at $1M** (dev), hold-out > 0.4-1.6 bps
(`research/big_account/REPORT.md`, BIG-05). Rebates of 0.75-0.8 bps need >= 1 % of venue maker volume (tens of $M per day);
the entry rungs need $20-25M per 30 d (Gate/Bybit/MEXC-old) or $25M per *week* (Binance). Our $10k run paces ~$16-18M / 30 d.

All numbers fetched 2026-12-21 from the public pages cited (page date in brackets where the page shows one). "unknown" = not on a public page.
No exchange contacted, no account, no form.

## Table (spot programs; bps = % x 100, so 0.008 % = 0.8 bps)

| venue / program | maker rebate by tier (bps) | entry / tier requirement | obligations (uptime, spread, depth) | how to apply | small account? | source (fetched 2026-12-21) |
|---|---|---|---|---|---|---|
| **Binance Spot Liquidity Provider** (promo to 2027-02-07) | T1 0.0; T2 **-0.4**; T3 -0.6; T4 **-0.8**. Taker = normal VIP fee | weekly maker share of all Binance spot maker volume: T1 0.05 % or $25M/wk; T2 0.15 %; T3 0.50 %; T4 1.00 %. Three tracks (total / BTC+ETH / ex-BTC+ETH), best track wins. Self-trades excluded, 0-fee pairs excluded, removed after 3 weeks below T1 | none published (volume share only). Daily + weekly reports | auto-enrolled at T1 volume. Trial: 30 d volume > $20M spot (or $100M futures) -> 4 weeks of T2 rebate; by email to mmprogram@binance.com or key-account manager (not sent) | **No.** T1 = ~$108M / 30 d; T2+ share of total venue volume (venue total unknown here) | https://www.binance.com/en/support/announcement/detail/fdf0711ce61345e697e3dbc067b32e40 (published 2026-11-18); https://www.binance.com/en/vip-portal/liquidity-hub |
| **Bybit Market Maker Incentive** (page updated 2026-12-07) | MM1 -0.10; MM2 -0.50; MM3 **-0.75**. Taker = Pro tier | MM1: 30 d USDT volume > $25M; MM2: 30 d maker share >= 0.1 %; MM3 >= 1 % (of all MMs' spot maker volume). Reviewed monthly; failing month -> may lose benefits | spot: none published (perps: order >= 10x min size) | email institutional_services@bybit.com, subject "Market Maker Application" (not sent). All new joiners 1-month trial. Not auto-upgraded | **No** (>$25M / 30 d to start) | https://www.bybit.com/en/help-center/article/Introduction-to-the-Market-Maker-Incentive-Program |
| **Bybit** older public table (different numbers, conflicts with the above) | MM1 -0.5; MM2 -1.0; MM3 -1.5 | MM1: 10M USDT monthly maker volume; MM2/3: rank 30-80 % / top 30 % among spot MMs | unknown | - | unknown | https://www.bybit.com/en/learn/bybit-guide/bybit-trading-fees (undated; **treated as stale**, help-center article is newer) |
| **Gate Global MM Program (GMMC)** (PDF 2026-11-27) | spot+margin: MM0 0; MM1 **-0.25**; MM2 -0.5; MM3 **-0.75** | entry: 30 d spot volume >= $20M (or $50M futures), on Gate **or other exchanges**. Tier by maker share 0.05 / 0.15 / 0.50 / 1.20 % **or** quoting rank (bottom 60 % / top 30-60 / 10-30 / top 10 %), best of two | quoted spread + depth per pair, sampled every 1 min, daily qualified %: BTC/ETH 5 bps -> $15k depth, 10 bps -> $30k; SOL/XRP 5 bps -> $7.5k, 10 bps -> $15k; group B 10 bps -> $3k, 30 bps -> $6k; group C 10 bps -> $2k, 30 bps -> $4k (cumulative USDT per side) | email mm@gate.com or key-account manager, with proof of 30 d volume elsewhere (not sent). 1-month trial; 60-day MM+1/VIP+1 trial offered to users from other exchanges. Not for UK / restricted locations | **Closest.** Depth asks are small; quoting-rank track pays by rank, not volume share. But entry volume $20M/30 d (our $10k run ~$16-18M pace, 1.1-1.3x short) and rank vs real MMs unknown | https://www.gate.com/gmmc ; PDF https://gimg2.staticimgs.com/image/gate_market_maker_program_26121_20261127_182712_4cf5c8112dca232f14ef9cbb61169a52.pdf |
| **KuCoin Global MM Program** (page undated) | S **-1.2** (taker 2.5); A -1.0 (3.5); B -0.6 (4.5). USDC pairs up to -1.5; fiat up to -1.5 | **no numeric threshold published.** "proven MM strategy, automated API, track record of meaningful volume or sustained liquidity on other exchanges"; advanced KYC; individuals allowed | unknown for tiers; 2-month assessment-free period, tier set in month 3 on actual performance | email mm@kucoin.com / Telegram KuCoin_MM_KA (not sent) | **Unknown.** Only program stating individuals are eligible and a 2-month no-obligation window; threshold for S/A/B hidden | https://www.kucoin.com/institution/marketMaker |
| **OKX** | public spot ladder (en-us page, VIP7-9 by 30 d volume): VIP7 -0.1 ($25-50M); VIP8 -0.25 ($50-90M); VIP9 **-0.5** (>$90M). BIG-05 notes global VIP8 -0.5 | volume ladder only; page mentions a "market maker tier assessment" but **no separate MM table is public** | unknown | unknown (no public application page found) | **No** (>= $25M / 30 d for any rebate) | https://www.okx.com/en-us/fees (cache 2026-12-20) |
| **MEXC** | spot is now 0 % / 0 % on all pairs (0-fee promo); the only MM page is **2021**: P1 needs 30 d volume >= 2000 BTC or negative maker + 200k USDT held; P2 1000-2000 BTC or 200k USDT assets or "maker-0 MM elsewhere". Rebate rates **not published** | see left | VIP perks, interest-free lending; no spread/depth rules | email mmservice@mexc.com / VIP manager (not sent) | **Unknown / no rebate**: spot already 0 % maker, no published negative fee | https://www.mexc.com/announcements/article/mexc-announcement-on-new-market-maker-program-4412120102425 (2021-12-15); https://www.mexc.com/support/article/mexc-0-fee-spot-trading-faq-264764306934491136 |

## Compare with BIG-05

BIG-05 gross (before fees), Binance BTC / ETH dev: $10k -1.23 / -1.27; $50k -1.30 / -1.61; $250k -1.58 / -2.06; $1M -2.47 / -1.98 bps.
Net = gross + rebate (maker fee negative). Best published rebate, **assuming the tier were earned**:

| deposit | gross BTC / ETH | + Binance T4 0.8 | + Bybit MM3 / Gate MM3 0.75 | + KuCoin S 1.2 | still negative? |
|---|---|---|---|---|---|
| $10k | -1.23 / -1.27 | -0.43 / -0.47 | -0.48 / -0.52 | -0.03 / -0.07 | yes (KuCoin S ~break-even before taker/other costs) |
| $50k | -1.30 / -1.61 | -0.50 / -0.81 | -0.55 / -0.86 | -0.10 / -0.41 | yes |
| $250k | -1.58 / -2.06 | -0.78 / -1.26 | -0.83 / -1.31 | -0.38 / -0.86 | yes |
| $1M | -2.47 / -1.98 | -1.67 / -1.18 | -1.72 / -1.23 | -1.27 / -0.78 | yes |

Notes: (1) the gross figures are Binance books; Bybit/Gate/KuCoin books were never recorded, so those columns are an extrapolation, not a replay (BIG-05 leftover 3). (2) Binance T4 needs 1 % of venue maker volume: orders of magnitude above a $1M deposit's volume ($1.5B / 30 d pace in BIG-02 is the order of tens of bps of share at most - exact share unknown, venue total not read). (3) Taker legs: every program above charges normal taker fees; BIG-05 net already includes the strategy's own taker fills. (4) Only KuCoin S reaches the BIG-05 break-even at $10k and only on paper (-0.03 / -0.07 = still < 0, within noise); no program covers the $250k-$1M rows.

## Reachability for a small account

- Common entry ticket: **$20-25M per 30 d** of spot volume (Gate $20M, Bybit $25M, Binance trial $20M, OKX VIP7 $25M). Our paced $10k run: $15.9-17.9M / 30 d (BIG-02) -> 1.1-1.6x short; $100k: $160-180M -> clears the ticket.
- The ticket gives 0 to -0.25 bps (Binance T1 0, Gate MM1 -0.25, Bybit MM1 -0.1). The -0.75/-0.8 bps rungs need 1-1.2 % of venue maker volume - not reachable.
- Individuals: KuCoin says individual accounts are eligible; Gate/Bybit/Binance pages say nothing either way (assume institution-oriented KYC). Gate excludes UK / restricted locations. User jurisdiction not assessed.
- Trial windows (Binance 4 weeks T2 = -0.4; Bybit 1 month; Gate 1-2 months; KuCoin 2 months no obligations) need a human email - **not done here**.

## Verdict

1. **Not reachable and enough: none.** Enough (>= 1.2 bps): only KuCoin tier S (1.2), threshold unpublished. Reachable at small size: none proven.
2. **Best candidate for a follow-up: Gate GMMC**, because (a) entry volume counts volume done on other exchanges, (b) depth asks are small (BTC/ETH $15k at 5 bps, group B/C $2-3k at 10 bps), (c) the quoting-rank track rewards quality not size, (d) 1-2 month trial. But max rebate 0.75 bps < 1.2 bps needed, so it only helps if quoting gross is first lifted by >= 0.5-1 bps (BIG-05 follow-up 1) **and** MM3/top-10 % rank is earned.
3. **KuCoin** is the only one that could pay enough (1.2 bps) and says small accounts apply; ask the threshold - needs a human email (not done).
4. Do not build on a rebate before gross >= ~ -0.5 bps: with the best realistic rebate (0.25-0.8 bps) the $10k cell stays negative.

## Unknowns / leftovers

- Binance total weekly spot maker volume (to convert 0.05 / 0.15 / 0.5 / 1 % into $) - not read; `research/big_account` has only our own pace.
- Binance "fiat pairs additional weight" + separate Fiat LP program (USD pairs up to 1.5 bps promo, announcement 2026-03-05, https://www.binance.com/en/support/announcement/detail/181b4f59ce234c11bd89a0d098b4c0ba) - snippet only, fiat/USD pairs not tested by BIG-05, terms not read.
- KuCoin tier S/A/B thresholds; OKX dedicated MM tiers; MEXC current MM rebate (none public, spot is 0 %).
- Bybit older table (-0.5..-1.5 bps) vs newer help article (-0.1..-0.75): conflicting; used newer (updated 2026-12-07).
- Gate PDF dated 2026-11-27 may change monthly; USD1 / futures tables ignored.
- Ask for later (needs a human): KuCoin thresholds, Gate/Bybit trial terms for a ~$20M / 30 d account.
- Scrape cache dates: Bybit page cache 2026-12-19, OKX fees 2026-12-20; others live 2026-12-21.
