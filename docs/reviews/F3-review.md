# F3-25 review - correctness, gates, parity

## Scope

Phase F3 strategy runtime on `develop` at 9cb58f1: `crates/bot_core/src/platform/runtime/*`, `platform/account/{mod,risk}.rs`,
`platform/exec/paper.rs` (reduce-only and terminal-order paths), `platform/strategies/*` (purity, clocks), the reused `quoting`,
`signals`, `regime` modules, `bin/strategy_host.rs` (secrets, execution), `platform/recorder.rs` (pf sampling), and
`research/f3_parity/REPORT.md`. Read-only review by a session that wrote none of this code; no product file changed, no
container touched, no DB read or write. Every finding was read in the code at the line given; nothing below is a guess.

Paper only: `PaperExecution` is the only `impl Execution` in the workspace (`crates/bot_core/src/platform/exec/paper.rs:794`).
So every "live" gate is judged as "not applicable in paper" plus what the paper build already does for it.

## Findings

Severity: P0 money / safety bug, P1 bug, P2 risk or missing evidence, P3 minor / before-live note.

R-01 | P2 (evidence) | research/f3_parity/REPORT.md:215 | L2 parity on the golden windows was not run again after F3-34. F3-34
added the `venue_room` cut to `mm` and a switch that turns it off only in `mm_parity`; the report says "Not run again: `mm_parity` on the
golden windows (`decision.sh`)". The L2 claim (>= 99.9 % identical commands) since F3-34 rests on the 9 unit tests of `mm_parity`
(REPORT.md:212) and on one digest equality of the default path (REPORT.md:213-214), not on the 8 golden windows the plan names. Fix:
run `research/f3_parity/decision.sh` with `venue_room: false` and paste the result into REPORT.md. Not a defect in the code.

R-02 | P3 (guard gap) | crates/bot_core/src/platform/runtime/strategy.rs:117-128 | The plug-in purity test scans only
`src/platform/strategies`. `mm` and `mm_pro` run code outside it that holds wall clocks and hash maps in non-test code:
`signals/cumulative_delta.rs:27` and `signals/large_print.rs:39` (`on_trade` uses `Utc::now()`), `regime/classifier.rs:88` and
`regime/rules.rs:93` (`timestamp: Utc::now()`), `quoting/core.rs:32,288,295`, `quoting/lead.rs:18`, `quoting/event_requote.rs:13`
(`HashMap`). Today this is harmless and was checked: `mm` calls `on_trade_at(&trade, now)` (`strategies/mm/mod.rs:290`,
`mm_pro/mod.rs:378`), overwrites the classifier's wall-clock stamp (`mm/mod.rs:126`), and the `HashMap` iterations of `QuotingCore`
are order-free (`min` at `quoting/core.rs:622-629`, exact `Decimal` sum at `quoting/core.rs:1041-1048`). Nothing stops a later edit
from calling `on_trade` or iterating a `HashMap` into an order list, which would break replay determinism without any test failing
except the digest. Fix: extend the guard to the modules a plug-in imports, or forbid the wall-clock variants there.

R-03 | P3 (before live) | crates/bot_core/src/platform/account/risk.rs:246-249 + account/mod.rs:295-299 | While locked or killed,
`reduces()` takes every `reduce_only: true` order as reducing whatever its size, and `open_same_side` leaves reduce-only orders out.
So a strategy can rest reduce-only orders that together exceed the position, and they skip every size limit (`risk.rs:288`
`if reducing { return Ok(()) }`). In paper this is safe: `PaperExecution` refuses a reduce-only order with no capacity
(`exec/paper.rs:427`), fills only what reduces (`exec/paper.rs:529`) and sweeps the rest when the position is gone
(`exec/paper.rs:672-685`). A live connector must keep that guarantee (spot venues have no reduce-only flag at all), or the gate must
count resting reduce-only size against the position. Covered by G1 below.

R-04 | P3 (look-ahead, small) | crates/bot_core/src/platform/runtime/source_pf.rs:199 | Replay over `pf_*` puts funding, mark and
open interest at their exchange time, every other stream at receive time + venue offset (`source_pf.rs:200`), i.e. about one
one-way latency later. A mark therefore reaches the core a few ms earlier in replay than live relative to books and prints of the
same exchange instant. The mark is the account's reference price (`account/mod.rs:271-273`), used by the collar and the position
limit (`risk.rs:268-313`) and by inventory P&L. Known and documented (`source_pf.rs:4-5`, plan F3 "differ" item 2: those tables have no
`ts_local`). Effect is ms-scale; listed so nobody reads replay mark-sensitive results as exact. Capture replay (F3-04) is not
affected.

## Checked and found sound (evidence for the gates)

- Gate path: strategy actions reach the engine only through `InstanceCore::execute` -> `submit` / `cancel_replace`
  (`runtime/core.rs:521-594`) -> `Account::place` / `cancel_replace` (`account/mod.rs:323-367`) -> `RiskGate::check` +
  `check_open_orders` (`account/risk.rs:256-343`). Host-wide gross exposure and daily loss are screened before storage
  (`runtime/portfolio.rs:1-7`, `core.rs:418-428` `resume_screened`). Unknown instrument and stale book refuse
  (`core.rs:562-577`; a stale book still lets a reducing order out).
- Warm-up: non-host orders are refused with code `warmup` (`core.rs:509-510`); the strategy is not called in `Created` or `Stopped`
  (`core.rs:457-460`).
- Position above limit via resting orders or partial fills: strategies run with `worst_case_position: true`
  (`core.rs:251`), so exposure = position toward the side + every resting same-side order by its *remaining* size
  (`account/mod.rs:295-299` `OrderView::remaining`, `risk.rs:306-313`).
- Kill: `set_killed(true)` cancels every opening order (`account/mod.rs:250-255`); drawdown and daily loss trip on every
  place / market event / tick (`account/mod.rs:461-500`). A kill is cleared only when the desk no longer has it
  (`runtime/kill.rs:690-703`), and the desk only clears with the PIN (`dashboard_api/src/strategies.rs:414-421`).
  A stored kill is read at start, the kill file first (`runtime/restore.rs:151-154`); halts refuse the start (`runtime/host.rs:673-675`).
- Restart, double order: a new generation is persisted before the core exists (`runtime/restore.rs:477`, `store.rs:286-293`), so
  client ids `<instance>-<generation>-<seq>` never repeat; pending orders of the last run are closed as rejected and never sent again
  (`restore.rs:335-337`, `restore.rs:499`); with the journal (F3-30) journaled orders without a row are inserted first and closed the
  same way (`restore.rs:453-458`, `restore.rs:454`). Intents are stored before execution (`core.rs:506-507`, `core.rs:514-515`, `core.rs:418-428`).
- Terminal-order pruning (F3-33 / F3-35): fixed on develop, terminal orders retire in close order (`exec/paper.rs:264`), and a touched
  order without a view is logged and stored as event `lost_order_view` (`runtime/host.rs:1295-1297`).
- Clocks: staleness uses the host's monotonic clock (`runtime/host.rs:309-320`, `host.rs:1101`); the core clock never goes back
  (`core.rs:395`); market events are re-stamped with it (`core.rs:659`).
- Plug-ins: no wall clock, randomness, `HashMap`, file or tokio use in `platform/strategies` (test `strategy.rs:117-128`, and a grep of
  the directory on 9cb58f1 found none). See R-02 for the modules outside it.
- Replay inputs: `pf_book` 1 s samples keep their own receive time (`platform/recorder.rs:99-110`), so sampling adds no look-ahead;
  row order is total (`source_pf.rs:185-186`).
- P&L: the split is counted from fills and prices, and the remainder is reported as `unattributed`, not hidden
  (`runtime/stats.rs:395-427`; test `stats.rs:612`).
- Parity report: tolerances fixed before the control runs and not changed (`REPORT.md:5-7`, `REPORT.md:165`); the first L3 result is
  reported as NOT PASSED (`REPORT.md:31`), the pass after F3-34 lists the misses explained by the control (`REPORT.md:169-179`) and why
  the venue cap differs from the old bot (`REPORT.md:182-196`). See R-01 for the missing L2 rerun.

## G1-G11 (router finance/trading-live)

| # | Result in paper | Evidence (file:line) |
|---|---|---|
| G1 | pass (pre-trade gate in code) | account/risk.rs:256-343 (rate, window, lock, instrument whitelist, collar + band, max order, max position worst case, leverage, open orders per venue and total); runtime/core.rs:246-258 (limits from config); runtime/portfolio.rs:1-7 (host gross + daily loss); halt cancels opening orders account/mod.rs:250-255, 461-500. Note R-03. |
| G2 | pass (a, b); c not applicable in paper | automatic: drawdown / daily loss account/mod.rs:468-500, stale cancel runtime/core.rs:726-733, panic -> kill runtime/kill.rs:672-677; manual: API kill without PIN, clear only with PIN dashboard_api/src/strategies.rs:414-421; persists across restart runtime/restore.rs:151-154, host.rs:673-675. Venue-side cancel-on-disconnect: no venue orders in paper. |
| G3 | pass | generation bumped and stored before the core: runtime/restore.rs:477, store.rs:286-293; intents stored before execution runtime/core.rs:506-507, 514-515; journal write-ahead runtime/journal.rs (F3-30). |
| G4 | not applicable in paper | no venue submit exists: the only `impl Execution` is exec/paper.rs:794. Before live: unknown outcomes need `PENDING_UNKNOWN` handling (F3-30 note, known limit 1). |
| G5 | pass for the paper account; venue reconciliation not applicable | runtime/restore.rs:463-468 (reconcile + plan, refuse and kill on mismatch), restore.rs:453-458 (journal recover); the strict check found the real bug of F3-33. |
| G6 | not applicable in paper | no live path: exec/paper.rs:794 sole Execution; bin/strategy_host.rs:544 runs with `ExecutionMode::Paper`. Stage ledger stays docs/ROLLOUT.md. |
| G7 | not applicable for orders; market data side pass | no venue orders; order rate below limits in the gate account/risk.rs:257-266; stale / lagged data stops quoting runtime/host.rs:1101-1109, host.rs:1201. REST budget of the terminal backfill is S-04b, not F3. |
| G8 | pass for staleness and ordering | monotonic host clock runtime/host.rs:309-320; never-backwards core clock runtime/core.rs:395; venue offset from pf_clock runtime/source_pf.rs:296. Signed requests / recvWindow not applicable (no keys). |
| G9 | pass | no exchange keys anywhere in the host; JWT_SECRET and CONTROL_PIN from the environment and checked at start bin/strategy_host.rs:541-544. See F3-security.md. |
| G10 | pass for the decision log; alert routes not re-tested here | every input, intent, refusal, action and exec is recorded runtime/core.rs:393, 507, 525, 598, 607; kill alerts via the desk runtime/kill.rs:672-685; digest of the decision log runtime/core.rs:360. |
| G11 | partial: L1, L2 (unit), L3 pass; L4 open | research/f3_parity/REPORT.md:167 (L3 passed, tolerances unchanged REPORT.md:165); L2 golden rerun missing R-01; L4 live needs F3-V03 (owner's PIN). |

## What F3-V03 would cover

F3-V03 (L4 live parity, waits for the owner's PIN) closes the open part of G11. It does not touch R-01 (a replay run, no PIN needed),
R-02, R-03 or R-04.

## Not covered by this review (left for F3-26 or a second pass)

Read only in part: `runtime/host.rs` (2.7k lines: `Runner::run`, `enforce`, the write queue), `runtime/kill.rs` beyond the enforcer,
`runtime/journal.rs`, `capture.rs` / `replay.rs` byte-exact path, `health.rs`, `records.rs`, the plug-ins `grid.rs`, `cvd_div.rs`,
`pairs.rs`, `probe.rs` line by line (only the purity guard and a grep were used), and the closing-only double-restart path of F3-33c
(item 3). No test was run by this review.
