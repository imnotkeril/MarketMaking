# LT-02 - MEXC long-tail pairs: selection, recorder list, mm_pro configs, replay runner (2026-12-22)

Why: on majors adverse selection is larger than the spread (BIG-05, MM-X01: gross -1.2 .. -1.5 bps even at MEXC's
0 maker fee). Long-tail alts quote wide spreads and MEXC charges 0 maker on them. S4-L01 (Gate, 3.5 h) was
inconclusive. This task picks 10 MEXC alts by public data, records them next to BTC/ETH, and prepares the mm_pro
replay that runs once >= 24 h are recorded. **Result of the first 24 h (2026-12-23): no sign of a profit, see the last section.**
Paper / public market data only: no key, no order endpoint, read-only DB.

## 1. Selection

Rule pre-registered in [SELECTION_RULE.md](SELECTION_RULE.md), committed (02cd0a5) before any per-coin number was
computed. Code: `python research/lt_02/select.py` (`--as-registered` = without amendment A1). Data: screener
`scr_samples` MEXC, 2026-12-06 .. 2026-12-22 00:00Z (689 USDT coins, simulated $-quote at the touch per 10-min window),
`scr_coins` 24 h volume, one public `GET /api/v3/exchangeInfo` snapshot (trimmed copy: [exchange_info.json](exchange_info.json)).
Score R = median spread / 10 s mid volatility (higher = the quote is wide against how far the mid moves while it rests).

### Deviation A1 (made after the first ranking, reported both ways)
The registered rule ranked **only tokenized US stocks** first: the whole top 10 were Ondo tokens (WMTON, AAPLON, COPON,
BILON, UBERON, TSLAON, ANETON, METAON, GOOGLON, SHOPON; 105 coins passed filters 1-9). They are not crypto alts (the
task's universe), their 24/7 MEXC book follows an exchange that is closed most of the week (the measured volatility
is mostly off-hours, so R is inflated), all print an identical ~340 trades/h at ~$150k/day (bot flow), and the
screener's touch quote got 0-7 fills on them in 14 windows. A1 excludes, by exchangeInfo `conceptPlates`, "Tokenized
Stocks", "Stablecoins", "Precious Metals", "Crude Oil" and **"Assessment"** (MEXC's delisting-review zone, the same
intent as filters 7 / 10), Ondo / xStock tokens the venue left untagged (fullName "(Ondo)", BILON, TTWOON) and wrapped
majors (WBTC ...). Nothing else changed: same filters, same score, same cut. With A1, 46 coins pass filters 1-9.

### Picks (rank order) and reserves
| # | pair | R | spread bps | sigma10 bps | tick bps | trades/h | vol/day $ | vol24 $ | depth50 $ | screener fills | rs30 bps | windows / days |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | DEP/USDT | 18.9 | 62.0 | 3.3 | 1.07 | 150 | 134k | 109k | 1,347 | 20 | +19.0 | 11 / 8 |
| 2 | SKR/USDT | 18.7 | 59.0 | 3.2 | 1.18 | 125 | 91k | 65k | 5,503 | 1 | +11.3 | 8 / 5 |
| 3 | WFI/USDT | 16.3 | 13.8 | 0.8 | 0.49 | 361 | 160k | 115k | 19,636 | 8 | -0.9 | 14 / 9 |
| 4 | KAS/USDT | 9.9 | 34.6 | 3.5 | 0.45 | 398 | 219k | 247k | 2,960 | 150 | +16.3 | 14 / 9 |
| 5 | TRADOOR/USDT | 9.4 | 42.2 | 4.5 | 1.68 | 146 | 75k | 61k | 1,610 | 26 | -9.9 | 11 / 8 |
| 6 | MIRA/USDT | 9.3 | 40.2 | 4.3 | 3.76 | 156 | 71k | 65k | 2,274 | 10 | +21.1 | 8 / 5 |
| 7 | BSV/USDT | 9.0 | 21.7 | 2.4 | 7.10 | 151 | 206k | 75k | 6,622 | 8 | +7.9 | 11 / 8 |
| 8 | XDC/USDT | 8.0 | 24.4 | 3.1 | 4.08 | 173 | 107k | 67k | 2,442 | 19 | -38.6 | 11 / 7 |
| 9 | ACT/USDT | 7.6 | 50.3 | 6.6 | 1.28 | 122 | 51k | 57k | 1,445 | 1 | -4.1 | 8 / 6 |
| 10 | TLM/USDT | 7.3 | 32.8 | 4.5 | 1.40 | 130 | 79k | 56k | 6,047 | 3 | +11.3 | 6 / 5 |
| r1-r5 | ARIA, SPX, FHE, LAB, ALGO | 6.4 .. 5.2 | | | | | | | | | | |

- rs30 = the screener's pooled 30 s realized spread before fees; filter 9 drops a coin only at >= 30 fills, so XDC
  (-38.6 on 19 fills) and TRADOOR (-9.9 on 26) stay in by the rule. Only KAS has a sample worth the name (150 fills).
  These are hints, not results: the replay below is the test, on data recorded after the selection period.
- Filter 10 (delisting notices, checked 2026-12-22 for the top 15): MEXC "Delistings / Spot" section, newest entry
  2026-06-11 (Meme+ zone tokens only, none of ours); "Delistings / All" page 1 (2026-12-07 .. 12-21) lists futures and
  stock-futures delistings only (LYN, PNUT, CORE, FLR, HNT, ... none of ours). Older pages were geo-blocked to the
  crawler, so "60 days" is covered by these two lists plus exchangeInfo (`st` = false, not in "Assessment") for all 15.
- Risks of the picks: volumes are small ($50-220k/day), trade counts of ~120-160/h on many look like venue bot flow;
  SKR, MIRA, ACT, TLM have 5-6 sampled days only; taker fee is 8 bps on 7 of 10 (5 on KAS, BSV, XDC). mm_pro does not
  hedge on spot (0 taker fills in X01), so the taker rate matters only if that changes.

## 2. Recorder: configurable symbol list (code)

- `mdx::Config::from_env` (one place, the binary only calls it): symbols from `MDX_SYMBOLS` if set and not blank,
  else the file named by `MDX_SYMBOLS_FILE`, else `BTCUSDT,ETHUSDT`. `parse_symbols` takes commas / blanks / new lines,
  `#` comments, any spelling (`BTC/USDT`, `btc_usdt`, ...), drops repeats; `validate` now also refuses duplicates
  (1-15 symbols = 30 channels of one socket, as before).
- [config/mdx_symbols.txt](../../config/mdx_symbols.txt): BTC, ETH + the 10 picks = 12 symbols, 24 channels.
  Compose `record-mexc`: `MDX_SYMBOLS` default now empty, `MDX_SYMBOLS_FILE` default `config/mdx_symbols.txt` (the
  image copies `config/`). Setting `MDX_SYMBOLS` in `.env` still overrides.
- Tests (`persistence::mdx`, 12 pass, 4 new): spellings / comments / repeats; precedence env > file > default and
  blank env falls through; missing file, bad numbers, empty and 16-symbol lists refused; the committed list parses,
  keeps BTC/ETH first and fits one socket.
- Smoke (real binary, real endpoint, scratch TimescaleDB, 75 s, removed after): 24 channels subscribed, all 12
  symbols written (books 15-149 rows, trades 2-401), `bad=0 dropped=0 reconnects=0`.

### Start command (orchestrator 7; not run here)
After this branch is merged into the main checkout (`docker-compose.yml`, `config/mdx_symbols.txt`, `crates/`):

```powershell
docker compose up -d --build record-mexc
```

```powershell
docker compose logs --tail 5 record-mexc
```

The start line must list 12 symbols and `channels=24`. `--build` rebuilds this service's image only (heavy: do it
when the one-heavy-container rule allows); it does not restart `platform`, `bot`, `bot-btc`. Check after an hour:
`SELECT symbol, count(*) FROM mdx_book WHERE ts > now() - interval '1 hour' GROUP BY 1;` (12 rows).

### Disk estimate
Smoke rate (75 s, quiet minute): books 13.2 rows/s for 12 symbols (majors 4/s, the 10 alts 9.2/s), trades ~10/s
(almost all BTC/ETH; the 10 alts print ~1,900/h together by the screener).
- Per day: books ~1.14 M rows x 191 B (compressed, live `md_book`) = **~220 MB**, trades ~0.67 M x 14.4 B = ~10 MB:
  **~230 MB/day compressed** (was ~75 MB/day for BTC+ETH), **~6.9 GB at the 30-day retention** (+4.6 GB).
- The newest day stays uncompressed (compression after 1 day): up to ~1.1 GB more (scratch table 1.3 kB/row incl.
  overhead). D: had 137 GB free. Re-measure after a day: `hypertable_detailed_size('mdx_book')`.

## 3. mm_pro configs and the replay

[configs/](configs/) (generated by [configs.py](configs.py) from the exchangeInfo snapshot; same settings for every pair,
fixed before any replay, nothing tuned): `mexc_spot:<SYM>:spot`, deposit $1,000, quotes $100 per side (S4-L01 size),
max position $500, at the touch (`base_spread_bps` 0), BIG-04 queue keep + toxic pull with `tox_flow_usd` 1,000,
fee tier `mexc_spot retail` (maker 0). Honest fills as S4-H01: mm_pro sends post-only limits only; the paper engine
puts an order at the **back of the displayed queue** (`paper_queue` default `cancels_behind`), checks post-only on
arrival, caps every fill by the print; **live 250 ms after the event** (125 ms market data + 125 ms order; cancels
the same). Tick / lot / minimum notional are in each file's header and re-read from the venue by `replay`.
Changes vs the X01 BTC/ETH yaml, all forced by the data: `touch` off (no BBO stream in `mdx`), `collar_bps` 300
(alt spreads), `stale_ms` 30,000 (thin books change rarely and the recorder writes a book only when it changed),
loss limits out of reach (research replay). No own-impact model exists for MEXC: with depth50 of $1.3-20k a $100
quote is small, but fills stay optimistic.

Runner [run.sh](run.sh) (one container at a time, `--cpus 2`, read-only DB through the main `.env`):

```bash
research/lt_02/run.sh ready                 # latest continuous segment per symbol; READY at >= 24 h
research/lt_02/run.sh build                 # release replay as replay_lt02 in mm-build-3 (PROFILE=debug for a quick one)
research/lt_02/run.sh run                   # pairs with >= 24 h: dev = first 16 h of the last 24 full hours, hold-out = last 8 h
python research/lt_02/agg.py                # out/summary.md: gross / net bps, spread / inventory split, markouts, $/h
```

Windows are fixed by the rule above before any result (no choice per pair). Earliest possible: 24 h 10 min after
`record-mexc` is recreated with the new list.

### DRY RUN (pipeline check only, not a result)
At 05:50Z only BTC/ETH were in `mdx_*` (recorder not yet recreated), so `run.sh dry btc` ran the LT-02 template (DEP
file with BTCUSDT swapped in) on the last 30 min, debug build:

| pair / set | from | hours | fills | notional $ | gross bps | net bps | spread bps | inventory bps | $/h | markout 5 s | markout 30 s |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| DRY RUN btc | 2026-12-22T05:00 | 0.7 | 194 | 7,929 | -2.18 | -2.18 | -0.42 | -1.76 | -2.59 | -0.99 | +0.06 |

It shows the chain works end to end (config parses, mm_pro accepts the MEXC instrument, replay reads `mdx`, the
$1,000 / $100 sizing, toxic pull fires: 221 / 215 pulls at the $1,000 threshold, which is low for BTC on purpose).
30 minutes of BTC say nothing about the alts.

## Checks
See the end of this file for the workspace test and clippy counts.

## Left behind / removed
- Git-ignored `research/lt_02/out/` (rankings, dry run). Binary `replay_lt02` (debug) and build cache in pool volume
  `mm-build-3`. Scratch DB container `mm-scratch-lt02-db` and network `mm-scratch-lt02`: removed.
- Not done here (orchestrator / next worker): recreate `record-mexc`; after >= 24 h `run.sh build` + `run.sh run`
  + verdict section.

### Check results (2026-12-22, image f332-rust:1.96 `--offline`, pool volume mm-build-3, `--cpus 2`)
- `cargo test --workspace --offline`: **1519 passed, 0 failed, 72 ignored** (develop 1515 / 0 / 72, +4 new tests).
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: clean (one `format_collect` in a new test fixed,
  `persistence::mdx` 12 / 12 re-run after the fix).

## Result on the first 24 h (2026-12-23)

**Answer: no sign of a profit, and too few fills to call it a firm no.** Ten pairs, deposit $1,000 each, maker fee 0, no taker fill.

- Data: 2026-12-22 07:00Z .. 12-23 07:00Z without a gap above 10 min; dev = first 16 h, hold-out = last 8 h, fixed in `run.sh` before the
  recording started. Replay built from f92af32, settings as in `configs/`, nothing tuned.
- Pooled over the pairs, bps of notional; interval = bootstrap over the 10 pairs:

| set | fills | notional | P&L | gross = net bps | spread earned | inventory | pairs in plus |
|---|---:|---:|---:|---:|---:|---:|---:|
| dev | 1,297 | $17,880 | -$108.21 | -60.5 [-160, +35] | +27.8 | -88.3 | 3 of 10 |
| hold-out | 245 | $4,573 | -$6.00 | -13.1 [-74, +23] | +24.2 | -37.3 | 3 of 10 |
| both | 1,542 | $22,454 | -$114.21 | -50.9 [-141, +14] | +27.0 | -77.9 | 2 of 10 |

| pair | dev: fills, P&L | hold-out: fills, P&L |
|---|---|---|
| ACT | 12, -$2.53 | 2, +$0.25 |
| BSV | 13, +$1.46 | 24, -$6.65 |
| DEP | 45, -$0.44 | 26, +$0.16 |
| KAS | 539, -$14.04 | 133, -$1.33 |
| MIRA | 555, -$101.65 | 32, +$2.82 |
| SKR | 69, +$4.48 | 6, -$0.79 |
| TLM | 0 | 1, -$0.06 |
| TRADOOR | 7, -$3.23 | 7, -$0.29 |
| WFI | 42, -$1.13 | 10, -$0.01 |
| XDC | 15, +$8.87 | 4, -$0.09 |

- No pair is in plus in both parts. MIRA makes 89 % of the loss; without it the pooled result is -9.0 bps, still negative.
- The spread is earned as hoped (about +27 bps), unlike on BTC / ETH. The loss is the position: with a handful of fills a day the bot
  holds what it bought while the price moves, and the marked position decides the result.
- Size: all ten pairs together traded $22,454 in a day. Even if the whole spread were kept, that is about $60 a day on $10,000.
- Not covered: one day only; no own impact on very thin books; placeholder latency; open positions are marked, not closed.
- What could change the answer: more days (the recorder runs on), and a rule against holding inventory. Neither is started here.

Both this run and MM-X01 were first made with the warm-up subtracted twice (`run.sh` moved `--from` back, and `replay` does it again), so
trading began 10 minutes early. Fixed in both scripts, all numbers here are from the corrected run; the picture was the same before.
