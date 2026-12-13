# Sprint S3 review (S3-R)

## Second pass, 2026-12-13 (after S3-F1..F4 and S3-B04, code at e2d6335)

**Verdict: P0 = 0, P1 = 0, P2 = 2 new, P3 = 6 new.** The four P1 of the first pass are fixed. "Nothing adopted" (wave A, AS, tuning)
is supported by the data. Nothing here blocks QUEUE row 5. The S3 PR may be opened; CI still has to confirm it.

### First-pass findings
- Fixed, read in the code or scripts: S3R-01..12. S3R-14 (`grid_agg.py`): not re-checked.
- Still open, no task covers them: S3R-13, 15, 16, 17, 18 (P2 / P3; wave F left them out).

### New findings
- **S3R-19 | P2 | `quoting/engine.rs:169` with `:219`, `:1122`** | A size change of any amount re-sends both sides. Size is notional / mid,
  rounded to the finest size step seen in the book; on Coinbase and Kraken that step is so fine that nearly every mid tick changes it.
  Measured in `base`, `pull` and `event` on 3 pair-windows: **70-91 % of Coinbase / Kraken re-posts keep the same price** (Binance 47-65 %),
  median size change 0.0005-0.006 %. Each one gives up the queue position. The timer alone uses up to 40 of the 45 Places / 10 s;
  `config.yaml` says "~1 order/s per venue", Kraken gets 3.3-3.5.
  Effect of ignoring changes under 1 % (3 windows x 2 pairs): Places -72 % Coinbase, -76 % Kraken in `base`; net moves by 0.09 bps at most;
  pull vs base +3.05 -> +2.98, event vs base +0.60 -> +0.47. **No S3 verdict changes.** It matters for a live venue and for the fast path.
  Fix task: ignore a size change below a configured fraction (default 1 %) when both prices are unchanged.
  `owns: crates/bot_core/src/{quoting/engine.rs,config.rs}, config/config.yaml`.
  `check:` unit test "a 0.01 % size change sends nothing, a regime size change still re-sends"; ETH d26a replay: Kraken Places down >= 60 %.
  It changes the F3-01 hashes: do it after the parity step F3-V03, or record a new baseline in the same commit.
- **S3R-20 | P2 | process** | The corrected paper model and the in-flight router have never run live. Images `bot` / `bot-btc` date from
  2026-12-07 03:19Z, before S3-F1..F3, and both bots are halted. The S3-B01 parity (+-15 % fills, +-0.3 bps) was measured on the old model.
  Fix task: after the next permitted paper restart, replay the same >= 6 h window and compare.
  `owns: research/s3_backtest/**`. `check:` fills within 15 % and net within 0.3 bps on both pairs, or the gap explained.
- **S3R-21 | P3 | `quoting/engine.rs` `send_within_budget`** | With the budget spent a venue stays without quotes until the window frees: 5.3-9.5 s
  in hostile synthetic markets with `event_driven` or `lead_pull` on. On real windows it is 0-1.8 % of the time. Both are off by default.
- **S3R-22 | P3 | `RECHECK.md`, `s3_tuning/REPORT.md`** | The sd printed next to a delta is over warmups. The standard error between the 8 windows is
  usually larger: lat20 +0.12 +- 0.09 / +0.17 +- 0.08 (ETH / BTC), e02 +2.32 +- 0.18 / +3.26 +- 0.38. RECHECK says so in its limits; the
  tables should show it. The 20 ms gain is not established either way.
- **S3R-23 | P3 | `s3_tuning/REPORT.md:29`** | "+3.4 to +7.2 bps in all 39 pairs" leaves out the pair of `base` itself: 40 pairs, minimum +3.20.
  Before fees the pull gives +0.06 to +0.42, median +0.25.
- **S3R-24 | P3 | `README.md:198`, `config.yaml:8-11`, `docs/S4_SUMMARY.md:12`** | Still describe front-of-queue paper or the voided -16.0 / -15.0 bps.
- **S3R-25 | P3 | `routing/router.rs:252-256`** | On a kill, Places waiting for a cancel are dropped without a REJECT event: CREATED stays open in the log.
- **S3R-26 | P3 | test gaps, the code itself is correct** | Mutation run of the S3-F fixes: 14 mutants, 9 caught, **5 survive** all `bot_core` tests,
  the integration tests included. A later change could break these fixes unnoticed (lines at `develop` after F3-13):
  1. `routing/router.rs:414`: a cancel sweep also forgets orders sent after it, so risk stops counting an order in flight against the position limit.
  2. `quoting/core.rs:726`: pulls are no longer spaced by `min_requote_ms` (S3R-05). The order budget still caps the Places, and that is tested.
  3. `routing/router.rs:224`: random instead of fixed `select!` order in the router (S3R-02).
  4. `routing/router.rs:144`: the router ignores the injected clock and uses the wall clock in a replay (S3R-02).
  5. `bin/backtest.rs:646`: no cancel on the venues after a halt in the backtest (S3R-12).
  Whether the F3-01 golden hashes catch 3 and 4 was not tried; that comparison is started by hand, CI does not run it.
  Fix task: one test per gap. `owns:` test modules of `routing/router.rs`, `quoting/core.rs`, `bin/backtest.rs`.
  `check:` each of the five mutations makes at least one test fail.

### Questions of the task
1. **Order budget, reconnect burst.** Probe through engine, router and paper venues (lead +-4 bps every 150 ms; 800 books in 400 ms after a
   3 s silence, on Binance and on Coinbase; four modes): at most 45 Places in any 10 s, never two orders on one side. Cancels are not capped (up to 53 / 10 s).
2. **Pulls.** Lead trending 40 s with laggards that never follow, and a lead that jumps and goes silent: the pulled side was off for at most
   2.45 s, and with the pull alone the other side kept quoting. No stuck pull.
3. **Clock and kill.** Live defaults to the wall clock. A Place in flight at a kill is swept by the second cancel pass (`supervisor.rs:324`). Read, not run live.
4. **Numbers.** All 3072 tuning runs recomputed from `fills.csv` with separate code: largest difference to `run.csv` 0.0001 $, 0 halted,
   0 fills from prints over 5 s late, inventory never above 4,970 $ (limit 5,000). `tune.py` output equals the report. The nine RECHECK configs I
   recomputed match. A fresh build of HEAD gave **byte-identical fills in 6 of 6** stored runs.
   Hold-out: h12 of the chosen config is 35 fills per warmup, as weak as the report says.

### Evidence
`rust:1-bookworm`, clean `git archive` of e2d6335: `bot_core` lib 736 passed, backtest 8, platform 2, replay 2, fault injection 8, replay determinism 7,
`shared_core` 82; 0 failed, TEST_EXIT 0. Clippy `-D warnings --all-targets` for both crates: CLIPPY_EXIT 0.
A pattern scan of the 12,190 lines added since `origin/main` found no secrets; the dashboard is unchanged since `origin/main`.
Mutation run (finished after the first version of this section), same commit: each mutant rebuilt, unmutated baseline clean. Caught: unknown queue
counted as empty, late prints, duplicate prints, paper not pipelined, orders in flight not counted, no deferral, cancel needing budget, unlimited
pull budget, random `select!` in the engine. The five survivors were run again with `--bins --tests`. Not covered: S3R-01 and S3R-08..11.
F3-13 later moved the quoting logic: `quoting/engine.rs:169` of S3R-19 is `quoting/core.rs:175` on `develop`.
**Not done:** `dashboard_api` tests (CI runs them), a repeat of the numbers with the Japan latencies.

---

## First pass, 2026-12-12

Date 2026-12-12. Reviewer: opus. Scope: 89ad32c, ac36682, 18e79ac, 22a779f, ea5d1c3, 72a683b, e63430a, c6aeb8c,
plus `tune.py` and `research/s3_as/REPORT.md` as of 974b1d6. Paper only; no product code or research script changed.

**Verdict: P0 = 0, P1 = 4, P2 = 9, P3 = 5.** The live path with S3 features off (the default) is sound. All four P1
are in the research loop: the "honest" backtest that judges wave A, AS and the tuning grid.
**Do not pick a config from the running `out/tune` grid**; fix S3R-01..04 and rerun it. The decisions taken so far
(wave A off, AS not adopted) keep the default, so none of them has to be reverted.

## P1

### S3R-01 | P1 | Daily-loss kill silently truncates 31-56 % of the honest runs (wave A and AS sweeps)
`crates/bot_core/src/bin/backtest.rs:583-592`, `risk/manager.rs:499-503`, `research/s3_tuning/tune.py:40-57`,
`research/s3_as/REPORT.md:66-74`.

The router trips the kill at -$300 (3 % of $10k, warmup losses included). Engine and router exit and the rest of the
window replays with nobody quoting. Nothing reports it: `summary.txt` has no halt line and logging is `off,backtest=info`.

Measured from `out/as` (last fill more than 0.5 h before the window end, 48 runs per config):

| config | halted runs | hours without quoting, of 288 |
|---|---:|---:|
| hon_base | 19 | 47 |
| hon_as_g005 | 27 | 66 |
| hon_as_g01 | 25 | 54 |
| hon_as_g02 | 18 | 46 |
| hon_as_g01_min6 | 25 | 59 |

Consequences:
- Dollar loss is capped near -$300 per run, so bad configs look better than they are. BTC on both hold-out windows
  halted in 3/3 base runs. The AS hold-out table (-1,081 .. -1,125 $ over 4 symbol-windows, cap about -1,200) mostly
  measures the loss limit, not the config.
- In d23b every run stops after about 2 h. The "+12.1 bps" AS gain and the "-21 bps" E01 loss on that window compare
  different hours of the day.
- Hours after the halt enter the Sharpe / DSR series as exact zeros.
- The mtm basis marks only at fills, so inventory open at the halt (-$3.8k in eth d23b) is not marked for the
  remaining 4 h. The docstring "cannot look good by holding its losers open" is not true for halted runs.

Not disclosed in the B03 or AS reports; S4-H01 mentions it for d23b only.

Fix: add a research switch that keeps the limit from ending the replay (e.g. `--no-loss-halt`, backtest only), or score
per active hour. Always write `halted_at` to `summary.txt` and a CSV column; `tune.py` and `grid_agg.py` must print
halted runs per config. Mark open inventory at the window end.

### S3R-02 | P1 | The honest backtest is not deterministic, and its noise is as large as the effects judged
`research/s3_backtest/REPORT.md:29-31` ("Two runs give identical fills"), `routing/router.rs:122,171,223`,
`quoting/engine.rs:876`, `routing/router.rs:160`.

Same binary, data and arguments, run twice (ETH 2026-11-26 03-05Z, warmup 15, honest): **193 vs 123 fills, -14.39 vs
-11.85 bps**, first difference at fill 22. Across the two sweeps (`wavea` and `as`, same base config): honest 0/48 runs
identical, optimistic 21/48. One honest run has a replicate sd of $14 (max difference $64, up to 299 fills).

The same base config, averaged over 8 windows x 3 warmups, moved from ETH -14.14 (B03) to -15.56 bps (AS). That 1.4 bps
is as large as the AS "gains" of +1.33 / +2.12, and neither report mentions it.

Two non-deterministic inputs are visible in the code; I did not separate their shares:
1. `tokio::select!` picks a random ready branch. With 160 ms latencies, commands, fills and books are often ready together.
2. The router stamps and ages books with `Utc::now()`. A wall-clock stall over 500 ms (chunk load, 8 parallel jobs)
   makes a Place fail as stale, which starts a reject backoff.

The tuning grid runs `WARMUPS=30` only: one noisy draw per cell, then the maximum of 96.

Fix: put the router on the injected clock; seed the runtime RNG in the backtest build (`Builder::rng_seed`, needs
`tokio_unstable`) or use `biased` selects there; add a test that two replays give identical fills. Until then run at
least 3 replicates per cell and print the replicate sd next to every delta. Correct the REPORT.md claim.

### S3R-03 | P1 | Honest latency is charged per command, one after another
`crates/shared_core/src/venues/paper.rs:638-639,699-700,728-736`, `routing/router.rs:257-260,298`,
`research/s4_honest_paper/REPORT.md:28-30`.

The router awaits every venue call, and the paper client sleeps `order + market_data` in each one. `cancel_all` sleeps
once per order. Probe (real `Router` + `PaperVenueClient`, 80+80 ms), time after the decision:

`old bid gone 161 ms, old ask gone 321, new bid rests 481, new ask rests 641, Kraken bid (queued behind) 801`

The report says the model gives "same arrival times as delaying the feed", i.e. 160 ms. The real delay is 160-640 ms per
requote and grows with the queue on other venues. Stale quotes stay exposed up to 4x too long, so adverse selection is
overstated. Anything that requotes more (E01, E02, low `requote_threshold`, short quote life) is penalised by an
artifact, and those are the knobs being tuned.

Fix: apply market-data latency once (delay the feed, or the decision), cancel a venue's orders concurrently, and do not
let one venue's simulated round trip block the others (per-venue order task). Then rerun the honest baseline.

### S3R-04 | P1 | The queue model puts us at the front of the queue for nearly every Binance order
`crates/shared_core/src/venues/paper.rs:325-331,398-399,440-441`, `persistence/recorder.rs` (depth 20),
`research/s4_honest_paper/REPORT.md:68-72`.

A price deeper than the shown book gives `level_size = None`, stored as `queue_ahead = 0`. Later updates only take the
minimum, so it stays 0 once the level becomes visible. Recorded Binance books hold 20 levels: median depth 0.61 bps
(BTC) and 1.50 bps (ETH). A bid 5 bps from mid was outside the recorded depth in **100 %** of snapshots (2026-11-26
10-11Z). Probe: a 1.0 bid below the shown depth, hit by a 0.3 print at its price, filled 0.3 at once.

This is the optimistic model, not the documented "risk-averse" one. In a sample run (eth d26a w30), at least 21 % of the
matched Binance fills (87 of 407) came only from prints exactly at our price, where the queue decides. The S4 conclusion
"the queue barely matters, there is usually no displayed size at our price" is therefore unproven: the size was unknown,
not zero. Live publishes 200 levels, so live paper and the backtest also use different queue models.

Fix: keep "unknown" as its own state and join the back of the displayed size when the level first becomes visible; until
then do not fill on at-price prints. Report the share of orders with unknown depth. Record deeper Binance books.

## P2

- **S3R-05 | `quoting/engine.rs:443,504-513,700-711`** | With `lead_pull` on and `event_driven` off, the engine budget is
  `usize::MAX` and `flush_pulls` ignores `min_requote_ms`. Probe, lead bouncing 1.5 bps every 100 ms: **170 Places in
  10 s on Coinbase** (cap 45). The router's risk cap still rejects the excess, so the venue cap holds, but the cancel has
  already gone through and the venue is left without quotes. This is the mode of every `_p` config in the tuning grid.
  Fix: set the budget whenever either feature is on and pace pulls with `min_requote_ms`.
- **S3R-06 | `quoting/engine.rs:1163-1172`** | A pull is blocked by the order budget, although it is a cancel. Probe with
  both features on and the budget spent: the lead jumps 15 bps, no cancel follows for 2.2 s and the exposed side keeps
  resting. The same applies to any requote once the cycle reserve is used. Fix: a cancel never needs budget; if the
  re-post does not fit, send the cancel alone.
- **S3R-07 | `paper.rs:350-365`, `market_data/coinbase.rs:196-230`** | Re-sent prints are matched twice. Coinbase
  re-sends old trades on reconnect: 351 of 1,838 BTC and 305 of 1,844 ETH prints on 2026-11-26 03-16Z are duplicate
  trade ids, all late (up to about an hour in the fills). Live paper has the same bug. 37-43 fills per 48 honest base
  runs came from prints over 5 s late. Fix: drop known trade ids and prints older than a few seconds before matching.
- **S3R-08 | `tune.py:45`** | Rows are sorted by exchange `ts`, but `mid_at_fill` is taken at `arrival`. A late print
  (S3R-07) is booked in the wrong hour or before the window, and the mark jumps to a future mid and back. Fix: read and
  sort by `arrival`.
- **S3R-09 | `tune.py:79-80,127`** | Configs with missing runs are dropped without a word, which also lowers the DSR trial
  count; a config with fewer warmups than the rest passes. If `base` is incomplete every comparison prints `nan`.
  Fix: print dropped configs, require equal warmup counts, fail when `base` is missing, use the grid size as N.
- **S3R-10 | `tune.py:146-149`, `research/s3_as/REPORT.md:56-74`, `grid_agg.py:50`** | The hold-out is no longer unseen.
  2026-12-07 is in the 8-window means that judged wave A (B03) and AS, and `tune.py` prints the hold-out result of the
  top 10. Fix: use days recorded after 2026-12-07 as the final hold-out, show it for the chosen config only, and exclude
  hold-out windows from `grid_agg.py`.
- **S3R-11 | `tune.py:86-93,151-158`** | With every config losing, "net - 0.5 x max DD" rewards small size and few fills,
  and the DSR of a negative Sharpe is about 0 whatever is chosen. The report must not present the winner as an edge.
  Fix: also rank at equal notional (net bps) and compute Sharpe / DSR on the paired hourly `config - base` series.
- **S3R-12 | `backtest.rs:583-592`** | After a kill nobody cancels the paper orders (live: `Supervisor::halt_trading`), so
  orders left at the halt can still fill. Fix: cancel all venues in the backtest when the kill trips.
- **S3R-13 | `quoting/avellaneda.rs:73-75`** | The spread and the skew use different inventory units. With
  `q = net / limit`, the term `gamma*sigma^2*tau/2` is correct only if one fill moves the position by the whole limit. Our
  fill is 5 % of capital against a 50 % limit, i.e. 0.1, so the volatility part of the spread is about 10x too large
  relative to the skew. The result is a verdict on this variant, not on Avellaneda-Stoikov. Fix: scale by
  `dq = quote_size / max_position` (and use `gamma*dq` in the log term), or state the simplification in the report.

## P3

- **S3R-14 | `grid_agg.py:25,54,62`** | `float("-")` raises when a venue row has no 5 s markout; the header says "mean over
  N windows" even if a config has fewer.
- **S3R-15 | `config.rs:1188-1202`** | `MM_BASE_SPREAD_BPS`, `MM_MAX_SKEW_BPS`, `MM_REQUOTE_THRESHOLD_BPS` and
  `MM_MAX_QUOTE_LIFE_MS` have no range check; a negative spread loads.
- **S3R-16 | `quoting/event_requote.rs:63-70`, `avellaneda.rs:102-105`, `lead.rs:161`** | If the wall clock steps back, the
  budget window, the variance estimator and the lead history freeze until it catches up (known Docker VM drift).
- **S3R-17 | `config/config.yaml:214-217`** | Live gate note: the 45 / 10 s cap is per process, while a venue order limit is
  normally per account. The ETH and BTC bots together can send 90. A kill followed by a resume within 10 s also starts a
  fresh window. Harmless on paper.
- **S3R-18 | `quoting/engine.rs:1179-1181`, `config.yaml:8-11`** | Comments still say the paper venue has no queue
  position. Under `fill_model: queue`, re-posting an unchanged side does lose its place.

## Checked and found OK

1. **Event path.** Cycle and event Places share one sliding window; event sends leave 4 for the cycle. Probe in a choppy
   market: event only 44 / 44 Places per 10 s (Binance / Coinbase), event + pull 44 / 45, cap 45. The router enforces
   the same cap independently. A reconnect burst is limited by `min_requote_ms`.
2. **Pull state.** One side per venue by construction. It ends on catch-up, `pull_max_ms`, or a stale lead. A direction
   flip replaces the side. Pause leaves an entry that expires on the next quote; kill / resume builds a new engine. If
   the kept side is in reject backoff both sides can be off, for at most the 30 s backoff.
3. **Clock.** Engine, risk manager and paper client default to `Utc::now`; `TokioClock` is built only in `backtest.rs`.
   The router is the one wall clock left on the simulated path that affects decisions (S3R-02).
4. **AS.** Formula and signs match the published solution apart from S3R-13. Units are consistent (bps, bps^2/s, 1/bps).
   Warm-up falls back to the linear model, gaps over 10 s restart the return, NaN and out-of-range settings are
   rejected. With `model: linear_skew` the code takes the old branch; 21 of 48 optimistic base runs are identical before
   and after the commit, and the rest differ within the S3R-02 noise. I suspected that the changing set of fresh venues
   inflates sigma^2; measured on 2 h of ETH it does not (aggregated / Binance-only = 0.95).
5. **Paper fills.** At-price prints are shared between our orders by price-time priority and never over-filled; partials
   and cancels ahead are correct. A print through our price fills the whole order whatever its size (0.001 print filled
   the remaining 0.4). That is the documented rule and reasonable, since the level is gone.
6. **Lookahead.** Books are emitted at receive time, trades at `recv_ts`, regimes at publish time. None found.
7. **Statistics.** SR0 and the DSR formula match Bailey & Lopez de Prado 2014 (raw kurtosis, `sqrt(T-1)`). Folds are
   chronological. Warmups are averaged, not summed. The mtm arithmetic is right. Realised vs marked P&L differs by only
   $3-6 sd per run, so open inventory is not a main bias outside halted runs. The `grid_agg.py` dollar column (product
   of means) is within $4 of the true mean.
8. **AS report.** It states that as_g005 passes the literal gate and that the dollar argument came after the numbers;
   that is honest. "Not adopted" stands: as_g005 halted more often than base, so its dollar loss is understated. Add the
   halts (S3R-01) and the replicate noise (S3R-02).
9. **Wave A vs live.** The report admits the single-window sign disagreement and gates on multi-window means.

## Evidence

`rust:1-bookworm`, SQLX_OFFLINE=true, repo read-only, volume mm-target, `-p bot_core -p shared_core`:

```
bot_core lib            test result: ok. 681 passed; 0 failed; 9 ignored
bin/backtest            test result: ok. 5 passed; 0 failed
bin/platform            test result: ok. 2 passed; 0 failed
order_path_fault_inj.   test result: ok. 8 passed; 0 failed; finished in 4.62s
shared_core             test result: ok. 78 passed; 0 failed
TEST_EXIT 0
clippy --all-targets -- -D warnings   CLIPPY_EXIT 0
```

Six review probes ran in a scratch copy of HEAD and are not in the repo; their output is quoted above. The two replays
used the existing mm-t2 binary mounted read-only. `dashboard_api` and the dashboard were not touched by S3 and were not
re-run.

## Trap-worthy

- A backtest that reuses the live risk layer also reuses its kill switch: report halts, or truncated runs pass as results.
- Paused Tokio time does not make a replay deterministic: `select!` is random, and any wall clock left on the path leaks in.
- Simulated latency inside an awaited client call adds up per command when the caller is serial.
- "Level not in the recorded depth" is unknown size, not zero size.
