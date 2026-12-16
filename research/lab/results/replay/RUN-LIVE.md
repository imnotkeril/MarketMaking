# F4-12: commands for the live DB (orchestrator)

Scratch result (this task): lab_runs H05 42, H06 28, H07 28 rows (H07: 16 ok + 12 aborted, see H07.md); lab_results 3 rows.
Digests are deterministic: a re-run on the live DB gives the digests of the scratch runs (check with `python -m lab list` + `lab_runs.digest`).

Prerequisites: no F3-V04 / LAT run active; Docker image `f332-rust:1.96`; drive D: > 25 GB free; replay binary builds into volume `mm-f412` (first build ~8 min, cached afterwards; volume `mm-f412` still exists).
Wall time: ~65 min with the three hypotheses in parallel (each `lab run` uses one replay container with 1 CPU, 2 GB).

```bash
cd <checkout containing this task's merge>           # crates/ must be clean: the replay binary is built from HEAD
export PYTHONPATH=research LAB_REPLAY_VOLUME=mm-f412 PYTHONIOENCODING=utf-8
# LAB_DSN unset = registry on the live DB (repo .env); do NOT set it to the scratch DB. Market data is read from the same DB, read-only.
PY=E:/Main/Dev/venvs/mm-lab/Scripts/python.exe
for h in H05 H06 H07; do bash research/lab/results/replay/run_days.sh $h > /tmp/days_$h.log 2>&1 & done; wait
$PY -m lab eval H05 && $PY -m lab eval H06 && $PY -m lab eval H07     # eval H05 takes ~4 min (pf_trades reads)
$PY -m lab board
```

Expected: `lab_runs` +98 rows (H05 42, H06 28, H07 28; H07 prints `!! H07 fold 2/5/6 rc=1` for the three short days, that is the 12 aborted rows);
`lab_results` +3 (H05 `no evidence`, H06 `negative`, H07 `no evidence`); `lab_trial_counts`: H05 6, H06 4, H07 4 (family) (global 14 = 6+4+4 on the scratch DB, plus whatever F4-11 adds on the live one).
Folds are days 1,2,5,6,7,8,9 (12-07 01:49Z start, 12-08, 12-11 .. 12-15); 12-09 / 12-10 have no pf_book. Optional later: day 10 (2026-12-16) once complete, as a forward window.
The replay outputs land in `research/f3_plugins/out/lab/` of the checkout that runs this; `lab eval` needs them for taker repricing: keep them.
