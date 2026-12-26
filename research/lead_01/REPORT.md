# LEAD-01 - quoting off a leading venue (2026-12-22)

**Window defect in the numbers below (warm-up counted twice): see the note of 2026-12-23 at the end.**

**Verdict (preliminary - step 3 dev only, hold-out NOT read yet).** Binance perps do not lead Binance spot by more
than the bot's latency (~10-20 ms), but Binance leads MEXC spot by ~0.25-0.5 s. On the MEXC dev windows the `lead_*`
part (k = 2 bps, hold 500 ms, skew 0.5) improves gross by **+0.18 bps (SE 0.05) on BTC, 8/8 windows better, and
+0.13 bps (SE 0.06) on ETH, 6/8**, while volume drops ~30 %. That is real but small: gross stays at -1.1..-1.25 bps, so
the leader alone does not make MEXC MM profitable. On the Binance spot follower (one dev window, d07b) the change is not
distinguishable from zero (+0.83 (0.80) BTC, +0.18 (0.34) ETH by hour), as step 1 predicts. Final verdict waits for
the MEXC hold-out (h1-h3), which has not been read - see Step 3.

Paper / recorded data only: no key, no live call, read-only database session.

## Step 1 - measured lead-lag

`python leadlag.py` (out/leadlag.json), `python agg.py` (out/leadlag.md, full tables). Windows fixed before any number
was read; the BIG-04 hold-out (12-14 04-16Z) and the MM-X01 hold-out (12-21 05:15-06:35Z) were left out.

- **A, perps -> Binance spot**: 18 h per coin (12-12 22-04Z, 12-13 08-14Z, 12-15 00-06Z). Binance spot BTC is not
  recorded after 12-16 09:34Z (only ETH since), so all A windows are before that.
- **B, Binance -> MEXC spot**: 12-21 00:35-00:58, 03:35-05:15, 12-22 02:45-05:00 (4.1 h per coin; MEXC recording starts 12-21).

Streams and their clocks (read from the recorders' code and checked on the data):

| stream | table | venue clock | host clock | resolution |
|---|---|---|---|---|
| perps prints | `pf_trades` (aggTrade) | `ts` = T | `ts_local` = arrival | every print, ms |
| perps BBO | `pf_bbo` (bookTicker) | `ts` = T | `ts_local` | on change, at most every 200 ms |
| Binance spot prints | `md_trades` | `ts` = trade time | `recv_ts` = arrival | every print, ms |
| Binance spot book | `md_book` | **none**: `ts` = host time the 100 ms diff was applied | `recv_ts` = 250 ms sampler drain | 100 ms diffs, sampled 250 ms |
| MEXC prints | `mdx_trades` (100 ms aggregates) | `ts` = deal time | `recv_ts` | 100 ms batches |
| MEXC book | `mdx_book` (partial depth) | `ts` = sendTime | `recv_ts` | ~2 pushes / s |

Clock quality: `pf_clock` (venue - host, once a minute) has the same offset for all five venues (median 70-86 ms since
12-12, p1 -220, p99 +1,740 ms; 12-22 03-05Z it drifts +115 -> +168 ms, ~0.5 ms/min): the **host clock** drifts, the
venues agree. Host-clock pairs are internally consistent within a window (both streams on one clock; drift over a 2 s
lag < 0.02 ms), but carry the network paths (Binance fstream vs stream vs MEXC). Venue-clock pairs carry the venues'
own clock error (unknown, NTP-grade, usually < 10 ms) and the venue's publishing delay. **Every estimate below was run
on both clocks**; where they agree within ~50 ms the lead is not a clock artefact. Prints of BTC/ETH on Binance are
within one tick of the mid (0.001-0.03 bps), so print prices are a full-resolution mid proxy.

### Estimators (per hour; SE = sd over hours / sqrt(hours))

1. **HY**: Hayashi-Yoshida correlation of log-price increments with the leader's clock shifted by +lag (async ticks,
   no interpolation; peak lag > 0 = leader leads). Normalised by the realised variances; with the sparse 100 ms MEXC
   aggregates it can exceed 1, read the **peak position**, not the level.
2. **CCF**: correlation of 10 ms last-tick returns, leader at t vs follower at t + lag, lags -2..+2 s; LLR = sum of
   squared correlations at positive lags / negative lags.
3. **Copy test**: leader moves of >= k bps within 100 ms (first tick of a cluster, 1 s cool-down); share the follower had
   already made (>= k/2 the same way in the 100 ms before = **pre**), share it copies within N ms, median delay, the share
   **still open** after a reaction time L (not copied by L, copied by 2 s) and the follower move left after L. Placebo =
   the same follower statistic at random times (~0.01-0.05 everywhere).

### Results (k = 2 bps; k = 1 and 3 in out/leadlag.md)

| leader -> follower | coin | clock | HY peak lag | CCF peak / LLR | events / h | pre | copied <= 100 / 250 / 500 / 2000 ms | median delay | open after 100 / 250 ms | move left after 100 / 250 ms (bps) |
|---|---|---|---:|---:|---:|---:|---|---:|---:|---:|
| perp prints -> spot prints | BTC | venue | +20 ms | 0 ms / 2.0 | 90 | 0.54 | 0.43 / 0.49 / 0.53 / 0.57 | 38 ms | 0.08 / 0.06 | 0.38 / 0.27 |
| perp prints -> spot prints | BTC | host | +10 ms | 0 ms / 2.4 | 96 | 0.49 | 0.41 / 0.46 / 0.48 / 0.53 | 85 ms | 0.07 / 0.06 | 0.37 / 0.27 |
| perp prints -> spot prints | ETH | venue | +15 ms | 0 ms / 1.3 | 65 | 0.64 | 0.29 / 0.36 / 0.42 / 0.46 | 104 ms | 0.07 / 0.06 | 0.29 / 0.15 |
| perp prints -> spot prints | ETH | host | +10 ms | 0 ms / 1.4 | 69 | 0.53 | 0.30 / 0.37 / 0.40 / 0.45 | 70 ms | 0.08 / 0.07 | 0.22 / 0.09 |
| perp BBO -> spot book | BTC | host | +15 ms | 44 ms / 2.1 | 79 | 0.29 | 0.31 / 0.59 / 0.65 / 0.67 | 123 ms | 0.27 / 0.05 | 1.25 / 0.40 |
| perp BBO -> spot book | ETH | host | +15 ms | 4 ms / 3.5 | 58 | 0.29 | 0.31 / 0.56 / 0.63 / 0.63 | 124 ms | 0.25 / 0.07 | 1.09 / 0.37 |
| perp prints -> MEXC prints | BTC | venue | +52 ms | 242 ms / 11 | 83 | 0.01 | 0.12 / 0.20 / 0.38 / 0.76 | 489 ms | 0.64 / 0.56 | 2.12 / 1.86 |
| perp prints -> MEXC prints | BTC | host | +150 ms | 237 ms / 10 | 79 | 0.00 | 0.08 / 0.17 / 0.34 / 0.75 | 525 ms | 0.67 / 0.59 | 2.28 / 1.93 |
| perp prints -> MEXC prints | ETH | venue | +50 ms | 410 ms / 10 | 82 | 0.01 | 0.10 / 0.20 / 0.43 / 0.76 | 465 ms | 0.67 / 0.57 | 2.11 / 1.80 |
| perp prints -> MEXC prints | ETH | host | +100 ms | 362 ms / 10 | 77 | 0.00 | 0.07 / 0.15 / 0.39 / 0.76 | 517 ms | 0.69 / 0.62 | 2.22 / 1.94 |
| perp BBO -> MEXC book | BTC | venue | +50 ms | 108 ms / 6.6 | 61 | 0.10 | 0.14 / 0.40 / 0.72 / 0.81 | 265 ms | 0.64 / 0.40 | 2.17 / 1.45 |
| perp BBO -> MEXC book | BTC | host | +62 ms | 120 ms / 5.8 | 61 | 0.11 | 0.15 / 0.38 / 0.73 / 0.82 | 264 ms | 0.63 / 0.41 | 2.14 / 1.44 |
| perp BBO -> MEXC book | ETH | venue | +40 ms | 493 ms / 5.5 | 59 | 0.09 | 0.20 / 0.45 / 0.77 / 0.79 | 234 ms | 0.57 / 0.35 | 2.09 / 1.42 |
| perp BBO -> MEXC book | ETH | host | +50 ms | 278 ms / 6.1 | 59 | 0.09 | 0.21 / 0.46 / 0.78 / 0.80 | 233 ms | 0.57 / 0.34 | 2.07 / 1.39 |
| spot prints -> MEXC prints | ETH | venue | +30 ms | 438 ms / 18 | 53 | 0.01 | 0.14 / 0.28 / 0.50 / 0.82 | 419 ms | 0.71 / 0.56 | 2.44 / 2.01 |
| spot prints -> perp prints | ETH | venue | -10 ms | 0 ms / 1.1 | 53 | 0.77 | 0.41 / 0.40 / 0.39 / 0.41 | 16 ms | 0.03 / 0.03 | -0.21 / -0.23 |

SEs of the copy shares are 0.01-0.05, of the delays 10-50 ms, of the moves 0.05-0.2 bps (out/leadlag.md).

### What it says, and how far to trust it

- **Binance perps -> Binance spot: no usable lead.** The two move together: HY peaks at +10..+20 ms on both clocks, the
  10 ms CCF peaks at 0 with only a mild tilt to the perp (LLR 1.3-2.4), and on 2 bps perp moves the spot has already
  moved in 49-64 % of the events (pre) and copies most of the rest within ~40-100 ms. What is left after a 100 ms
  reaction is ~7 % of the events and 0.2-0.4 bps per event; the replay latency on Binance spot is 80 ms market data +
  80 ms order. The spot-book row looks better (0.27 open after 100 ms, 1.1-1.25 bps left) only because `md_book` is a
  100 ms-diff book sampled every 250 ms on host time: by 250 ms it is 0.05-0.07 open, as the prints say. Reliability:
  high (18 h per coin, both clocks agree, every print).
- **Binance (perps and spot) -> MEXC spot: a real lead of ~0.25-0.5 s.** MEXC almost never moves first (pre 0-11 %),
  copies only 7-21 % of a 2 bps Binance move within 100 ms, 15-46 % within 250 ms, ~75-82 % within 2 s; median delay
  ~250 ms for the book, ~500 ms for prints (a move needs a trade to print). After a 250 ms reaction 34-62 % of the
  events are still open with 1.4-1.9 bps of the move to come. CCF asymmetry is strong (LLR 6-18) and the HY curve peaks
  at +40..+150 ms and stays above the zero-lag value out to +200..+300 ms. Venue and host clocks agree within ~50 ms,
  so the MEXC/Binance clock error and the network paths do not explain it. Reliability: medium - only 4.1 h per coin
  (two days, quiet Asia/EU night hours), and MEXC data is coarse (2 Hz book, 100 ms aggregated prints): the true MEXC
  reaction may be faster than the 2 Hz book can show, so the delays are upper bounds for the book and the
  "move left" values are the most uncertain part.
- The perp does not lead the Binance spot in a way that a bot behind 80+80 ms can use, but either Binance market leads
  MEXC by more than MEXC's 125 ms replay latency. Step 2 was built for that case; step 3 tests it on both followers.

## Step 2 - the leader input (code, default off)

- **`mm_pro` part `lead_*`** (`crates/bot_core/src/platform/strategies/mm_pro/lead.rs`, wired in `mod.rs`, params in
  `pro.rs`): `lead_enabled: true` makes the **last instrument** the leader; it is subscribed (`lead_stream`: `trades` =
  its prints, or `bbo`) and never quoted. The part keeps a basis = time-weighted average of ln(follower mid) -
  ln(leader price) (`lead_basis_ms`, 30 s); the gap = ln(leader) + basis - ln(follower mid) is the move the follower
  has not made yet. On every leader row and every follower book: |gap| >= `lead_move_bps` pulls the side the follower
  is about to run into (gap up: asks, down: bids) for `lead_hold_ms` (extended while the gap stays); the engine sees
  the pulled quote rejected (its backoff), as with the toxic pull. `lead_skew` (default 0) shifts both quotes by that
  share of the gap (cap `lead_skew_cap_bps`), post-only safe (`q01::place`). A leader older than 2 s or reported stale
  is not used. Follower = the first quoted venue. Counters `lead_pulls`, `lead_quotes` in the stop log.
  (The engine's own `quoting::lead` does the same between the three quoted spot venues only; a perp or another
  exchange cannot be fed into it, hence a separate part.)
- **`replay --source md ... --lead-source pf`** (`bin/replay.rs`): the instruments the md recording does not have
  (the leader perp) are read from `pf_*` by a `PfSource` and merged by arrival with the md rows
  (`source_md::merge_until`; both sources expose a `frontier`, rows are released only below both). md rows keep their
  md times (MEXC books at the venue's sendTime, prints at host receive time), pf rows the pf runtime clock
  (host receive + measured venue offset). Catalog of the leader from the database, no REST call. Refused with
  `--scenarios` and without `--source md`.
- **Clock bias of the replay (conservative for the leader):** MEXC prints - the fills - arrive at host receive time,
  the leader at host receive + offset (~+115..170 ms on 12-22). The leader therefore reaches the strategy ~0.1 s
  later relative to the fills than it did on the host; the replay understates what the leader can avoid.
- Tests: `lead.rs` (basis, pull sides, hold, stale, skew), `mm_pro/tests.rs` (ask pulled before the follower moves vs.
  lifted without the leader; leader must be last; subscription; skew), `source_md` (merge order, ties, carry),
  `bin/replay.rs` (options, md/pf split), and the end-to-end `runtime/replay.rs::lead01` through `HistoryHost`:
  flag off = the same `Summary` (digest included) and decision log as without the parameter; leader rows fed to a
  lead-off instance change nothing traded; flag on avoids both stale fills.


## Step 3 - replay (status: dev done, hold-out pending)

**Status on 2026-12-22 ~05:50Z.** Dev replays finished (MEXC 48 runs, Binance d07b 6 runs). Then the run was stopped
by the owner's order (machine overloaded). MEXC hold-out windows h1, h2 were already replayed for base and lead2s,
but **their results were not read**; h3 (12-22 05:00-06:00Z) was **not run**. Binance hold-out (h14a/b) is not
due: the dev gain there is not > 2 SE. Nothing in this section uses hold-out numbers.

Setup: `windows.txt`, `variants.txt` (both fixed before any replay), cells from `instances.py`:
- MEXC: the MM-V01 mm_pro set, $10k, touch off, 125 ms placeholder latency, `--md-tables mdx`, 10 min warm-up.
- Binance: BIG-05 `mm-<pair>.yaml` toxkeep cell on the 3 golden spot venues, follower = Binance spot,
  `--md-schema golden`, 15 min warm-up.
- Lead variants add `binance_usdm:<PAIR>USDT:perp` as the last instrument (latency 0, retail fee tier, never
  quoted) and run with `--lead-source pf`.
- Variants: `base`; `lead2` (pull only); `lead2s` (pull + skew 0.5, cap 3 bps).

Gross = equity - deposit + fees (open position marked), in bps of fill notional. Delta = variant - base on the same
window, mean (SE = sd / sqrt(windows)). Table from `agg3.py` (dev rows; `out/step3.md`):

| venue | pair | variant | windows | fills | notional $ | gross bps pooled | gross bps mean (SE) | delta bps vs base (SE) | gross $ delta (SE) | windows better |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| mexc | btc | base | 8 | 9699 | 1,900,870 | -1.30 | -1.31 (0.04) | - | - | - |
| mexc | btc | lead2 | 8 | 8229 | 1,489,742 | -1.21 | -1.20 (0.05) | +0.10 (0.05) | +8.40 (1.44) | 6/8 |
| mexc | btc | lead2s | 8 | 7686 | 1,367,626 | -1.13 | -1.13 (0.06) | **+0.18 (0.05)** | +11.52 (1.49) | 8/8 |
| mexc | eth | base | 8 | 11631 | 1,903,141 | -1.37 | -1.38 (0.03) | - | - | - |
| mexc | eth | lead2 | 8 | 9855 | 1,396,722 | -1.31 | -1.31 (0.03) | +0.07 (0.03) | +9.81 (0.97) | 5/8 |
| mexc | eth | lead2s | 8 | 8914 | 1,271,531 | -1.25 | -1.24 (0.06) | **+0.13 (0.06)** | +12.73 (1.05) | 6/8 |
| bin | btc | base | 1 | 9179 | 306,523 | -1.20 | - | - | - | - |
| bin | btc | lead2 | 1 | 4288 | 147,171 | -0.99 | - | +0.22 | +22.41 | - |
| bin | btc | lead2s | 1 | 4695 | 157,560 | -0.48 | - | +0.73 | +29.40 | - |
| bin | eth | base | 1 | 6599 | 326,082 | -1.04 | - | - | - | - |
| bin | eth | lead2 | 1 | 3945 | 193,818 | -1.33 | - | -0.29 | +8.27 | - |
| bin | eth | lead2s | 1 | 4610 | 208,707 | -0.79 | - | +0.25 | +17.52 | - |

Binance d07b split by hour (`hours.py bin d07b 2026-12-07T08:00:00Z 2026-12-07T14:00:00Z`; hours share inventory,
so the SE is rough): BTC lead2 +0.67 (1.16) 2/6 hours, lead2s +0.83 (0.80) 4/6; ETH lead2 -0.17 (0.21) 2/6,
lead2s +0.18 (0.34) 3/6. Not > 0 by 2 SE, so no Binance hold-out.

- MEXC base agrees with MM-X01 at $10k (dev BTC -1.41, ETH -1.39 bps), so the harness is sane.
- Lead pulls: ~240 (BTC) and ~260 (ETH) per hour on MEXC, ~550 / ~390 per hour on Binance d07b. Each variant
  drops 20-35 % of MEXC fill notional and ~50 % on Binance.
- The gross $ deltas are positive everywhere, but much of that comes from simply trading less at a negative edge.
  Only the bps delta is the quality gain.
- Skew helps on top of the pull in all four cells.
- **Dev choice for the hold-out (fixed 05:40Z before any hold-out run; git-ignored `work/choice.txt`): `lead2s`.**
- Bias: the replay delivers the leader ~0.1 s late relative to MEXC prints (Step 2), so the MEXC gain is
  understated rather than overstated. MEXC books replay at venue sendTime and prints at host receive time. Check this
  for the baseline's adverse selection with SIM-01.

**To finish step 3** (read the hold-out once; outputs land in `out/`, git-ignored, h1/h2 already there):

```
cd research/lead_01
PATH="/e/Main/Dev/venvs/mm-lab/Scripts:$PATH" bash run.sh run 2 'mexc_(btc|eth)_(base|lead2s) h3 '
PATH="/e/Main/Dev/venvs/mm-lab/Scripts:$PATH" python agg3.py   # hold-out rows = set "hold-out"; read once
```

If out/ is lost, the full step 3 is:
- `bash run.sh run 2 'mexc.* (a1|d[1-7]) '` (48 runs, 10-30 s each)
- `bash run.sh run 2 'bin.* d07b '`
- `bash run.sh run 2 'mexc_(btc|eth)_(base|lead2s) h[1-3] '`

Binary: `target/release/replay_lead01` in volume `mm-build-1`, built from d4772f9. To rebuild:
`cargo build --release -p bot_core --bin replay` and copy it to `replay_lead01`.

Tests (d4772f9 + this commit, no Rust change since): `cargo test --workspace` 29 suites, 1525 passed, 0 failed,
72 ignored. `cargo clippy --workspace --all-targets -- -D warnings`: clean.

## Note 2026-12-23: warm-up counted twice (BT-01)

`run.sh` moved `--from` back by the warm-up although `replay` subtracts `--warmup-mins` itself, so every step 3 run began
trading one warm-up early: MEXC 10 min (a1 +67 %, d1-d7 +33 %, h1-h2 +25 % of the window), Binance 15 min (+4 %). The script
is fixed. Step 1 does not use `replay`.

One cell rerun before and after the fix, the one with the most fills: Binance BTC `base`, d07b (12-07 08:00-14:00Z), binary
`replay_lead01`. "Before" equals the stored output (digest c5857ada7de4a2af).

| run | first fill | fills | notional $ | net bps | gross bps | net $/h | gross $/h |
|---|---|---:|---:|---:|---:|---:|---:|
| before | 07:45:06Z | 9,179 | 306,523 | -10.85 | -1.21 | -55.4 | -6.2 |
| after | 08:02:15Z | 9,330 | 303,916 | -10.92 | -1.25 | -55.3 | -6.3 |

- This cell: no material change (bps within 0.07, net $/h within 0.2 %, gross $/h within 3 %). The Binance conclusion stands.
- **Not measured: MEXC**, where the verdict lives and the extra share is far larger. The deltas are paired (base and variant
  had the same window), but ETH +0.13 (SE 0.06) is close to its bound. 48 dev runs, about 8-24 min one at a time, would check it.
- **Before the hold-out is read:** the stored h1 / h2 runs have the defect and `run.sh` skips them (`done` marker). The
  command under "To finish step 3" would mix them with a fixed h3. Run h1-h3 into an empty `out/` instead.
