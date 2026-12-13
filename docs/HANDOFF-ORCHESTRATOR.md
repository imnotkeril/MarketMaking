# Handoff - orchestrator
status: consumed
date: 2026-12-13
from-chat: local_220e228c-170f-43d8-8450-eace6407cb2d (341k tokens)

## Goal
Run the QUEUE of `docs/plan.md` to the end through worker sessions. Rules: `docs/ORCHESTRATOR.md` (incl. "Parallel mode"), workers: `docs/WORKER.md`.

## The owner's permissions, in their words (2026-12-12 / 13)
- "Я прямо разрешаю тебе самому запускать, продолжать и заменять рабочие сессии в этой папке".
- "ебаш прям жоско можешь юзать опус сверхвыфсокий ультракод, прям дохуя одновременно агентов можешь запускать на рзные планы которые не
  мешают друг другу": every worker on `claude-opus-5-5`, effort xhigh, several at once.
- "Да, вливай": merge checked branches of these sessions into local `develop`.
- "Да, оба разрешаю": restart / rebuild `bot`, `bot-btc`, `platform` in paper; push `develop` and open a PR. Merge to `main` stays with the owner.
- Code does not wait for trading tests.
- "как дойдет тут сессия до 400к сам сделай новый чат оркестратор и запусти".
Not covered, ask each time: money, servers, exchange keys, live, deleting data, PIN.

## State
- develop @ 135b846 plus the commit of this file, about 60 commits ahead of origin, nothing pushed. PR not opened.
- Merged and ticked: F3-01..08, F3-13, F3-14, BIG-02, LAT-01, LAT-03, LAT-04, S3-B04 (nothing adopted), S3-R second pass (P0 = P1 = 0).
- **Blocker of push / PR:** 4 tests in `runtime/host.rs` fail on merged develop (F3-06 x F3-07). F3-09 fixes it as its first own commit.
- Live: `strategy-host` on 127.0.0.1:8087 with probe-a / probe-b. `bot`, `bot-btc` are halted by their daily loss limit ($300) since 12-06 /
  12-07; only the owner's PIN clears it; advice given: leave it.
- Recorder `mm-record-recorder-1` runs; hole 2026-12-12 11:55Z - 21:37Z (power loss). LAT-02 check not before 2026-12-15 21:37Z.

## Running workers (ids; notes go to the old chat only)
| Task | Session | Where | Target volume |
|---|---|---|---|
| F3-15 `mm` plugin + core.rs wiring, LimitsCfg, replay --source md | local_8f61cd51-08b3-462c-bc6a-ec8f5d004cca | claude/f3-15-mm-376eb7 | mm-t |
| F3-09 host risk, kill; first the 4 broken tests | local_816757aa-85a5-4bdb-9a19-445cb55d152d | claude/f3-09-kill-9c8252 | mm-t2 |
| F3-18 grid | local_119acc7c-314a-4f11-b76d-d0ea1977e667 | claude/f3-18-grid-3ac031 | mm-target-t |
| F3-19 cvd_div | local_c360977a-7e6a-406f-b4bd-a278275c935d | claude/f3-19-cvd-f81680 | mm_test_target |
| F3-20 pairs | local_d09e1e81-30ad-4c04-84c9-1ee7c2f66be2 | claude/f3-20-pairs-5aec6a | mm-w1 |
| F3-V01 live acceptance | local_8a7ad5e9-ec40-4bd4-80a2-4d43c1894566 | main checkout, develop | mm-target |
| S3-R close-out: mutation result, one commit in docs/review | local_e92c9eb9-bb2d-4410-a652-d5a329be8502 | main checkout | mm-cargo-t |
Idle and finished, do not give them new work: all other linked sessions.

## Next
1. Ask each running worker by SendMessage (one call per response if auto mode gives no verdict) to report to your session when it ends its
   turn, and schedule the hourly check.
2. F3-09 reports the fix commit -> cherry-pick it into develop, run the workspace tests with `--no-fail-fast` and clippy -> then check the diff
   for secrets, push `develop`, open the PR to `main`, read CI, tick S3-R when it is green, remove the OPEN DEFECT line in STATE.
3. Merge each finished branch, tick it, write its STATE line, run the workspace tests on develop. Expected conflicts: one registry / `mod`
   line per plugin.
4. Then: F3-10 (after F3-09), F3-16 (after F3-15), BIG-04 design and BIG-02 rerun on `mm` (after F3-15), F3-11 -> F3-12 -> F3-V02, F3-22..24.
   `host.rs` has one writer at a time: 09, 10, 11, 12, 22.
5. In the background, when builds are quiet: the S3-B04 finalists with `PROFILE=japan` (research/latency/profiles/run.sh); LAT-03 repeat.

## Traps
- New sessions start at your own effort. To get xhigh: brief "reply only READY", then `set_session_effort` xhigh, then SendMessage "GO".
- After a usage limit the workers do not wake by themselves: send each one "continue". The owner's spare resets are pressed by the owner.
- Workers that read whole files die at 300k before writing code; `docs/WORKER.md` says how to avoid it.
- The S3 reviewer takes `tune.py` permission only from the owner directly.
- Volume `mm-t2` also holds the prebuilt backtest binary used by `baseline.sh` and the sweeps: check that it still exists before replays.
- Docker disk is D:\Docker\disk\docker_data.vhdx; D: had 48 GB free, stop builds below 25 GB. Deleting caches needs the owner's yes.
- Host cargo is broken: `rust:1-bookworm`, `MSYS_NO_PATHCONV=1`, `SQLX_OFFLINE=true`, print PIPESTATUS.
- The Windows clock drifts about 1.1 ms a minute.

## Open for the owner (blocks nothing)
- Old terminal gap: several resting sells can flip the position past the cap; fix = `worst_case_position: true` in `config/terminal.yaml`.
- Q1 paper risk limits, Q2 ETH bot, Q3 old containers, F-01 Telegram, SEC-1, AWS account, test keys.

## Verify
- `git log --oneline -5` contains 135b846
- `docker ps` shows strategy-host, platform, bot, bot-btc, mm-record-recorder-1

## 2026-12-13 17:25Z
The owner wants the first chat as orchestrator: role back at `local_220e228c-170f-43d8-8450-eace6407cb2d`; `local_37a17737-efe1-439a-83e3-cc155211a9d8` stopped.
