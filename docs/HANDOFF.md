# Handoff
status: consumed
date: 2026-12-12
from-chat-tokens: 345000

## Goal
Owner (asleep, wants autonomous progress, report in Russian): finish every unfinished phase in docs/plan.md, then
plan and start F3 (Strategy runtime, docs/platform/BLUEPRINT.md section 5). Order: rest of Sprint S3, then F3.

## State
- Done today: F2-V02 closed (lock screen seen in browser on scratch account), H-B23 and S3-B02 ticked (already
  delivered by S2-B01 / S4-H01), S3-B03 done (research/s3_backtest/REPORT.md "S3-B03"), S3-T01 code done:
  `quoting/avellaneda.rs`, `quoting.model: as` (default linear_skew), k fit research/s3_as (REPORT.md has model + k).
- Running: background AS sweep (build + `sweep.sh as ../s3_as/configs.txt`, PROFILES "honest optimistic", 480 runs,
  ~15-25 min). Log: research/s3_backtest/out/as_sweep.log, ends with `AS_SWEEP_EXIT <code>`; results out/as/.
- Compose stack up (started 12-12 07:3x local). Branch develop, tree clean after this note's commit.

## Decisions
- Wave C judged on the honest paper profile; `base` is the best wave-A config (nothing adopted in B03).
- Backtest gates only on multi-window means (8 windows x 3 warmups); one 6 h window is +-0.4 bps noise.
- AS k defaults fitted on the 6 training windows only (binance 0.48, coinbase 0.25, kraken 0.35); 2026-12-07
  (d07a, d07b) is the S3-B04 hold-out and must not be used for selection.
- AS does not apply the regime spread multiplier (sigma is the vol input); venue offset and skew cap still apply.
- Tuning objective: hourly net $ (ETH+BTC) - 0.5 x max DD, expanding walk-forward, DSR with trials = grid size.

## Next
1. When as_sweep.log shows AS_SWEEP_EXIT 0: `python research/s3_backtest/grid_agg.py as --venues`, append results +
   verdict to research/s3_as/REPORT.md (AS wins only if multi-window honest net beats base on both symbols), tick
   S3-T01 in docs/plan.md, STATE line, commit. Live A/B only if the backtest wins (it then needs the owner).
2. S3-B04: `cd research/s3_backtest && WARMUPS=30 bash sweep.sh tune ../s3_tuning/configs.txt 8` (96 configs x 8
   windows x 2 pairs = 1536 runs, ~30-40 min, run_in_background), then `python research/s3_tuning/tune.py tune hon`
   -> research/s3_tuning/REPORT.md, tick, commit. Chosen set becomes default only after a live A/B (owner).
3. S3-R: reviewer (opus) on S3 diff (event path budget, pull never both sides, clock refactor, AS, honesty of
   numbers) -> docs/review/s3-review.md, fix P0/P1, commit. Do NOT push/PR (needs owner yes). Then F3 planning
   (architect) into docs/plan.md `## Phase F3`.

## Open questions
- none (push/PR of S3 to main and any live A/B wait for the owner).

## Traps
- PowerShell `[IO.File]` uses the process cwd, not `cd`: always pass absolute paths.
- Do not rebuild the mm-t2 binary (`e02_e03_sweep.sh build`) while a sweep runs: jobs use ./target/release/backtest.
- Cargo tests/clippy run in docker with volume mm-target (separate from mm-t2): see CLAUDE.md / old note.
- Honest profile: ~500-750 fills per 6 h, deltas between configs are noisy; compare means over all windows.
- research/*/out/ is git-ignored; reports must hold the tables.

## Verify
- `git log --oneline -6` shows e13f644 (tick S3-B03) and 72a683b (AS model)
- `tail -3 research/s3_backtest/out/as_sweep.log`
- `docker compose ps` -> terminal, dashboard, platform healthy
