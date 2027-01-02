# F4-18: H01 v2, density bounce on the perps deep book

Prepared by task F4-18p. One command runs the whole thing once the F4-14 recorder has enough days (about 2026-12-30).
Everything is offline: recorder files on D:, no database, no network, no keys, paper only.

**Status (2026-12-26): closed for insufficient data, no verdict.** The owner closed it before any run. The fixed dates give 5 usable dev
days (needs 8) and at most 3 hold-out days, 8 of the 14 needed: the recorder had gaps and the PC was off from 12-24 07:14 to 12-26 06:19
UTC. The hold-out (2026-12-26 .. 12-29) was never read, so this says nothing about the idea itself. `dry-run`, `dev`, `holdout` and
`run` refuse; `verify` and `ready` still work. A new try is a new version with its own dates, registered before it reads anything; by the
dry run it needs about 60 usable hold-out days. The text below describes the plan as it was frozen.
`FROZEN.sha256` matches the code up to commit 3bbc3df; later `verify` differences are expected.

## How it was to be run (closed, the commands refuse)

From the repo root (the main checkout after this branch is merged). PowerShell:

```powershell
$env:PYTHONPATH = "research"; E:/Main/Dev/venvs/mm-lab/Scripts/python.exe -m f4_18 ready
```

`ready` prints which days are usable and why it is not ready (exit 1). When it says `"ready": true`:

```powershell
$env:PYTHONPATH = "research"; E:/Main/Dev/venvs/mm-lab/Scripts/python.exe -m f4_18 run --jobs 8
```

(bash: `PYTHONPATH=research MSYS_NO_PATHCONV=1 E:/Main/Dev/venvs/mm-lab/Scripts/python.exe -m f4_18 run --jobs 8`.)

`run` = `verify` (frozen files unchanged) -> `ready` -> dev stage -> hold-out stage. It stops with a clear message at the first
failed gate and never reads the hold-out unless the dev stage chose a set. Output (git-ignored): `research/f4_18/out/dev/`
(`REPORT.md`, `choice.json`, `dev_sets.csv`, `dev_trades.csv`, counters) and `research/f4_18/out/holdout/` (`REPORT.md`,
`done.json`, `holdout_trades.csv`). The report is the verdict page; `done.json` is its machine form.

Time: the book is rebuilt from the files at about 23 s per recorded hour per instrument in one process (a day of one
instrument is about 9 min), cached per instrument-day under `research/lab/data/.cache/h01v2` (about 0.4 GB a day for the five
instruments). 15 days x 5 instruments is about 11 h of CPU: roughly 1.5-2 h with `--jobs 8`. Run it with nothing else heavy
(F3-V04 / LAT measurements). The dry-run cache of the F4-18p worktree is not in the main checkout; copy
`research/lab/data/.cache/h01v2` there to skip the days already built (the cache key contains the build constants, so a stale
entry cannot be picked up by changed code).

## What is frozen (`H01_v2.yaml`, `FROZEN.sha256`)

Pre-registration, committed before any run on the perps files: market (Binance USD-M SOL, XRP, DOGE, LINK, SUI), rules and the
8-set grid (identical to H01 v1: entry offset 10 / 20 bps x target 50 / 70 bps x density 1.5 / 2 x the 5-min volume), fees
(`config/fees/binance_usdm.yaml`, retail verdict, vip3 beside), the objective (largest t-statistic of per-trade net bps among
sets with >= 10 dev trades, ties to the lower index), the kill rules, the split and the thresholds. `FROZEN.sha256` lists the
hash of every file that decides a trade (yaml, `h01v2.py`, `h01.py`, `perps_rec.py`, `density.py`, `event.py`, the fee file);
`python -m f4_18 verify` and the stages refuse if one changed. A change after the freeze is a committed amendment (delete
`FROZEN.sha256` in a commit that says why, then `freeze`) before any hold-out read, or a new version.

Split (UTC, `[from, to)`): **dev 2026-12-15 .. 12-26 (11 days), hold-out 2026-12-26 .. 12-30 (4 days)**. Usable = an instrument-day
with >= 20 hours holding both depth and trade files; a calendar day counts with >= 3 of 5 instruments. Ready = dev >= 8 usable days,
hold-out >= 3, all >= 14, and UTC day 12-29 complete.

**Finding of 2026-12-23: the split above can no longer be filled.** 12-15, 12-18, 12-19 and 12-21 are not usable (first day, recorder
gaps), so dev reaches 7 usable days at best (needs 8) and both parts 11 (needs 14), even without another gap. `run` will refuse
on 12-30; `ready` shows this under `best_case` and `out_of_reach`. Waiting alone does not help, because the dates are fixed.
Trades are the larger problem: the dry run had 3 trades in its best sets over 30 instrument-days. At that rate the 10 dev trades take
about 20 usable days and the 30 hold-out trades about 60 (five instruments; 3 trades are a very rough estimate, the true rate can
be five times lower or three times higher). A move by a week would make the run possible, not the verdict.

**If the data is short** (see the finding above): `run` refuses and says which part is short. Do not shorten the thresholds or move
the split after looking at anything. The honest options are to wait (the recorder keeps going; the hold-out dates stay unseen)
or to commit an amendment that moves BOTH dates later (say, +7 days) before any hold-out read.

## What the run does

1. Dev: every dev instrument-day is rebuilt from the files (book from the snapshot + `pu` chain, density tracker as v1) and all 8
   sets are simulated with the lab's event engine (latency 50 ms, retail fees, rules 1-2 of plan F4). One set is chosen by the objective.
   No chosen set (fewer than 10 dev trades for all) = the hold-out is not read (kill rule), the run ends.
2. Hold-out: only the chosen set, once, on the hold-out days. `done.json` blocks a second read (the second attempt needs a new version).
3. Verdict (`REPORT.md`): trades, retail mean net bps with a moving-block bootstrap 95 % CI (the lab's `mean_ci`, seed from `H01@v2`),
   gross mean, vip3 beside, smallest detectable mean (80 % power), approximate DSR with the family count 16, exit reasons, per symbol.
   `evidence` needs >= 30 hold-out trades, CI above 0, gross > 0, DSR >= 0.95; `negative` = CI entirely below 0; else `no evidence` with the
   reasons listed. This is provisional: the DSR here uses the dev Sharpes of the 8 sets as trial variance, and q (across the board) and
   PBO are not computed. The board row comes from the lab (next section).

## Putting it on the board (`python -m lab board`), needs the database up

Not exercised in F4-18p (the stack was down). After the run, from the repo root with the stack up (`PYTHONPATH=research`):

```powershell
python -m lab new research/f4_18/H01_v2.yaml
```

then, for each UTC day D from 2026-12-15 to 2026-12-29 that `ready` lists as usable (event runs are per UTC day = one fold; the cache
makes them fast; the ids and days are the harness's, `--module` selects the perps setup):

```powershell
python -m lab run research/f4_18/H01_v2.yaml --module lab.setups.h01v2 --from 2026-12-17 --to 2026-12-18
python -m lab eval H01 --version 2
python -m lab board
```

`lab eval` walk-forwards over all recorded days; its verdict and the family trial count (v1's 8 + v2's 8) are the board's. If it differs
from the harness verdict, the harness verdict (fixed split, hold-out read once) is the pre-registered one; say so in the report.
The plan check for F4-18 is `python -m lab board` showing H01 v2 with the family trial count including v1.

## Dry run of 2026-12-22 (F4-18p)

`python -m f4_18 dry-run`: the dev stage on the dev days recorded so far, clamped inside dev, hold-out unread, no choice written.
Output: `research/f4_18/out/dry_run/` (`REPORT.md` starts with "DRY RUN - NOT A VERDICT"). It proves the pipeline end to end on
real files (reader, book, tracker, engine, report); the numbers are descriptive only.

Result (6 dev days with data, 12-15 .. 12-21 = 30 instrument-days; 12-19 has no files, 12-18 / 12-21 are 4-5 h each; only 12-16, 12-17,
12-20 reach the 20-hour usable rule, so the real `ready` would say NOT READY today: 3 usable dev days of 8 needed):

- the pipeline ran end to end on the real files in about 35 min of book rebuild (5 processes) + 30 s of simulation;
- **signals are rare: 2-5 per set over all 30 instrument-days.** The four offset-10 sets traded 0 (all 5 limits unfilled: rule 1, the
  outer clip is close to the 15-minute density), the offset-20 sets 1-3 trades each. No set reaches the 10 dev trades the frozen
  objective needs, so on this data **no set would be chosen and the hold-out would stay unread**;
- the first dry run found one real data problem, fixed before any hold-out read and re-frozen (commit `fd68237`): zero-size prints
  (11-259 per instrument-day) made the engine divide 0 / 0; `h01v2.py` now drops them.

What to expect on 12-30: at this signal rate (about 0.1 signal per instrument-day and set, offset-20 sets about 0.05 trades),
15 days will give on the order of 10 trades for the best set, so a `no evidence, too few trades` outcome is likely. That is the
pre-registered, honest result; the filters are not loosened to make trades (kill rule). More days or more instruments are a new version.

## Known limits

- Trades are cut at UTC midnight (day folds, as in the lab); the share of `end` exits is in the tables.
- One clip instead of two, no post-fill eaten / pulled exit (engine interface), funding left out: same as v1, stated in the yaml.
- Rule 1 (no queue position) makes fills at the density rare and late; rule 4 (sub-second): eaten vs pulled is read from 100 ms diffs.
- Book depth: 1000-level snapshots; levels beyond only appear once a diff touches them.
- Tests: `python -m pytest research/lab/tests/test_f4_18.py` (synthetic data in temp dirs; no D: access, no database).
