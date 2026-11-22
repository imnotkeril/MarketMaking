# Audit: qa (docs/QA.md)
mode: shadow
author-model: sonnet · auditor-model: opus

## Verdict
FIX
Verdict GREEN is stated while an open tier-B bug (R-09) and an untested tier-A trigger path (N-1) remain, the AC table and browser pass are missing, and the tier-A auth area lacks missing/expired-token tests.

## Checklist
| # | Item | Result | Evidence |
|---|---|---|---|
| 1 | Every tier-A area has strict tests incl. error and auth paths (list them) | FAIL | docs/QA.md:21 "`auth.rs` 113-136, `dashboard_api/lib.rs` 276-326; live: wrong PIN rejected on clear-kill" (no missing/expired Bearer test exists in crates/dashboard_api/src; see A-03). Order-path tier-A areas are listed with file:line, spot-checked 16 refs, all resolve to the named tests |
| 2 | Production build, typecheck, full suite green with 0 failed and 0 skipped; output pasted | PASS | docs/QA.md:33 "364 passed, 0 failed, 0 ignored"; auditor re-run of `cargo test --workspace` on host: EXIT=0, 281 + 8 + 39 + 36 passed, 0 failed, 0 ignored |
| 3 | Every P1 AC is verified (test id or browser step) in the AC table | FAIL | docs/QA.md has no AC section; SPEC section 5 ACs are not mapped (see A-04) |
| 4 | Browser pass on the production build: 0 console errors on critical flows (or each explained) | FAIL | docs/QA.md:170 "Browser E2E not re-run in H-Q1 (no UI change since the H-F9 / H-F8 Playwright passes)" (see A-05) |
| 5 | Tests ran on the TEST database only (name shown in the log) | PASS | docs/QA.md:48 "the unit/integration tests use in-memory stores only (no database, `MemoryKillStore`, `RecSink`)" |
| 6 | Verdict GREEN only if nothing open in tier A/B | FAIL | docs/QA.md:6 "it is tier B (lost quotes, no exposure), not tier A." (see A-01, A-02) |
| 7 | Audit done per rules/audit.md | N/A | this report is that audit; Disposition and STATE line are the orchestrator's |

Router step 7 (trading-live) items: counts pasted (PASS, docs/QA.md:33), soak summary (PASS, docs/QA.md:134 "Window 19:54:54 - 20:11:46 UTC = 16 min 52 s, 17 samples"), drills passed (PASS, docs/QA.md:104 and :117), parity note (PASS, docs/QA.md:149 "Parity note (G11) - read this before reading any PnL."), soak >= stage-1 duration not met but stated as a limit (docs/QA.md:163) and the verdict is scoped to paper-ready (docs/QA.md:6), consistent with the router's Done-when line on paper-ready.

## Findings
- A-01 | P1 | source: checklist:6 | at: docs/QA.md:156 | quote: "`spawn_clock_monitor` and `spawn_health_sampler` (the wiring of drift / all-down triggers) live in `main.rs` (binary) and have no automated test" | scenario: the risk map puts kill-switch triggers in tier A (docs/QA.md:14) and line 6 claims 0 open tier-A issues, but the only production code that feeds the drift and all-venues-down triggers is untested (tests 3 and 4 call `trip_on_trigger` directly, crates/bot_core/tests/order_path_fault_injection.rs:404 says the sampler 'feeds AllVenuesDown'); a wrong threshold or a missed spawn in main.rs:149-152 means the bot keeps quoting through a total outage or a clock drift and QA stays GREEN; the all-down path was also never exercised live | fix: either test the two spawns (H-B24) before GREEN, or reclassify N-1 as an open tier-A item and set the verdict accordingly
- A-02 | P1 | source: checklist:6 | at: docs/QA.md:6 | quote: "it is tier B (lost quotes, no exposure), not tier A." | scenario: the exit check forbids GREEN with anything open in tier A/B; R-09 is open and classified tier B by the document itself, so the GREEN verdict that release-prep and docs will rely on is not allowed by the checklist (the trading-live router row only names tier A, so this may need a user waiver instead of a fix) | fix: fix R-09 (H-B23) before GREEN, or record a user waiver for R-09 and cite it next to the verdict
- A-03 | P1 | source: checklist:1 | at: docs/QA.md:21 | quote: "`auth.rs` 113-136, `dashboard_api/lib.rs` 276-326; live: wrong PIN rejected on clear-kill" | scenario: the listed tests cover password, token roundtrip, wrong secret, PIN compare and Origin/Host; there is no test that `/api/control/kill` or `/api/control/clear-kill` rejects a missing or expired Bearer token (process/qa.md How 1 requires the missing/expired matrix for tier A); a regression that drops the token check on clear-kill would let any local request resume a halted bot with no failing test | fix: add tests for missing, malformed and expired JWT on the control routes and the WS handshake, and list them in the risk map row
- A-04 | P1 | source: checklist:3 | at: docs/QA.md:171 | quote: "Tier-A branch coverage was not measured (no `cargo llvm-cov` in the toolchain)" | scenario: QA.md has no AC table, so none of the SPEC section 5 ACs is mapped to a test or browser step; e.g. SPEC 5.7 'Coverage targets met per §14.3: `risk/` 100%' is left unverified (line 171) and SPEC 5.4 manual KILL cancelling all paper orders in under 1 second and the <1us pre-trade benchmark have no row, yet the GREEN verdict reads as the MVP being accepted | fix: add the AC table (SPEC 5.1-5.7, one row each: test id, browser step, prior QA report, or 'not verified'), and keep the verdict consistent with unverified rows
- A-05 | P1 | source: checklist:4 | at: docs/QA.md:170 | quote: "Browser E2E not re-run in H-Q1 (no UI change since the H-F9 / H-F8 Playwright passes)" | scenario: the document contains no browser pass and no console-error count, and does not give the path of the earlier H-F8/H-F9 evidence, so a reader cannot check that the PIN-gated kill/clear-kill UI (tier-A control plane) had 0 console errors on the production build; git confirms the dashboard is unchanged since 43b046d (H-F9), so the reuse is plausible but unverifiable from QA.md | fix: cite the earlier Playwright pass file (viewports, flows, console errors 0) or re-run it on the current production build

## Notes (non-blocking)
- N-01 | opinion | at: docs/QA.md:155 | Riskiest assumption: R-09 has 'No exposure risk' because 'the engine always cancels before posting'; this is argued, not tested, and it is the basis for keeping R-09 out of tier A.
- N-02 | opinion | at: docs/QA.md:38 | The pasted 'test output tail' is a reformatted summary with labels, not raw cargo output; the auditor's re-run matched the counts exactly (281 / 8 / 39 / 36, exit 0), so the numbers are confirmed.
- N-03 | opinion | at: crates/bot_core/tests/order_path_fault_injection.rs:202 | The suite's stability rests on a fixed 200 ms sleep in `start_feeds_after_boot` (process/qa.md pitfall 'fixed sleeps instead of waits'); under heavier CI load the R-09 race can return as flakes.
- N-04 | opinion | at: docs/QA.md:6 | process/qa.md exit check says 'nothing open in tier A/B' while the trading-live router row says 'zero open tier-A issues'; the orchestrator should decide which governs when judging A-02.

## Disposition
| id | verdict | by | note |
|---|---|---|---|

Read: E:/Main/Dev/coding-brain/rules/audit.md, E:/Main/Dev/coding-brain/process/qa.md, E:/Main/Dev/coding-brain/routers/projects/finance/trading-live.md, E:/Main/Dev/coding-brain/templates/QA.md, docs/QA.md, docs/REVIEW.md, docs/SPEC.md, crates/bot_core/tests/order_path_fault_injection.rs, crates/dashboard_api/src/auth.rs, crates/dashboard_api/src/lib.rs, crates/bot_core/src/main.rs


## Disposition (orchestrator, 2026-11-23)
| Finding | Disposition | Evidence |
|---|---|---|
| A-01 monitor wiring untested | FIXED | H-B24 563b52b: crates/bot_core/src/monitors.rs, 7 tests red-first (4 failed vs stub), mutation of either trip caught |
| A-02 GREEN with R-09 open | ACCEPTED as user decision | QA.md verdict rewritten "paper-ready, CONDITIONAL"; R-09 tier B, H-B23 in backlog for the user |
| A-03 no bad-token tests on control/ws | FIXED | df9b166 crates/dashboard_api/tests/control_auth.rs (6 tests) |
| A-04 no AC table | FIXED | df9b166 QA.md section 10 (32 rows: 5 verified / 21 partial / 6 not verified) |
| A-05 no browser pass | FIXED (by reference) | df9b166 QA.md section 11; dashboard unchanged since 43b046d |
