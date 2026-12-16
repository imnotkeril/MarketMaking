# F3-25 review - correctness, gates, parity

## Scope

Phase F3 strategy runtime on `develop` at 9cb58f1: `crates/bot_core/src/platform/runtime/*`, `platform/account/{mod,risk}.rs`,
`platform/exec/paper.rs` (reduce-only and terminal-order paths), `platform/strategies/*` (purity, clocks), the reused `quoting`,
`signals`, `regime` modules, `bin/strategy_host.rs` (secrets, execution), `platform/recorder.rs` (pf sampling), and
`research/f3_parity/REPORT.md`. Read-only review by a session that wrote none of this code; no product file changed, no
container touched, no DB read or write. Every finding was read in the code at the line given; nothing below is a guess.

Pass 2 (2026-12-16, another session that wrote none of this code, develop 593bdb5 = no product change since 9cb58f1): the
`host.rs` Runner line by line (`run`, `message`, `input`, `collect`, `screen` / `denial`, `write_ahead`, `flush`, `enforce`,
closing-only state), `journal.rs`, `capture.rs` and the capture replay, `source_md.rs`, `restore.rs` (closing-only plan, warmup),
`kill.rs` Enforcer, `portfolio.rs`, the start path of `bin/strategy_host.rs`, and the plug-ins `grid.rs`, `cvd_div.rs`, `pairs.rs`,
`probe.rs` line by line. Evidence beyond the code: the strategy-host log of its 2026-12-15 14:03:58Z start (`docker logs`, read
only) and two read-only queries (`default_transaction_read_only = on`). Findings of pass 2 are R-05..R-09 and the R-03 note.

Paper only: `PaperExecution` is the only `impl Execution` in the workspace (`crates/bot_core/src/platform/exec/paper.rs:794`).
So every "live" gate is judged as "not applicable in paper" plus what the paper build already does for it.

## Findings

Severity: P0 money / safety bug, P1 bug, P2 risk or missing evidence, P3 minor / before-live note.

### Status (F3-26, 2026-12-16)

| Finding | Severity | Status | Evidence / reason |
|---|---|---|---|
| R-01 | P2 | fixed (evidence) | `decision.sh` rerun on the 8 golden windows x 2 pairs with `venue_room: false` (F3-26, 6958560): 61 of 3,223,040 commands differ, 99.9981 % identical, 0 unexplained, L2 PASSED, the same as F3-16; table in `research/f3_parity/REPORT.md` "F3-26". `decision.sh` takes `BT_IMAGE` now (default unchanged). |
| R-02 | P3 | fixed | `runtime/strategy.rs` tests: the purity guard also scans `signals`, `regime`, `quoting`, `platform/indicators` (no test items, no comment lines); 15 reviewed places with their reason, any new clock, hash map, id, I/O or `on_trade` call there fails; plug-ins may not call `signals.on_trade(` nor hold a `HashSet`; every `classify(` in a plug-in overwrites the stamp on the next line. No product code changed. |
| R-03 | P3 | deferred (before live) | The paper clamps hold (`exec/paper.rs:444-451`, `:529-531`, `:677-692`). Counting resting reduce-only size in the gate changes what `cvd_div` may rest: a decision for the live connector (G1, gates G0-G11), not a paper fix. |
| R-04 | P3 | accepted | Known limit, documented (`source_pf.rs:4-5`); ms scale; capture replay is not affected. |
| R-05 | P3 | deferred | The fix changes the staleness rule of every runner (`host.rs:1101`, `:1136`) on the hot path and needs a measured start (receive time against the wall clock; trap: the Docker VM clock drifts). Its own task, with L1 / L2 and a live start log. |
| R-06 | P3 | deferred | `NoBook` for every run makes a kill's flatten wait for a fresh book: G2 "flatten now" against paper P&L accuracy is the owner's call, not a fix. |
| R-07 | P3 | deferred (before live) | G3 (persist before send) against G2 (flatten now) for a live kill; consistent in paper. |
| R-08 | P3 | fixed | `bin/strategy_host.rs` `Fleet` names every task (`join_next_with_id`), `Control::unexpected_end` kills the instance of a failed task in the desk (`Desk::task_failed`, alarm `panic`), the final `desk.flush` stores it, a restart keeps it off. Tests `control.rs` `a_failed_task_kills_its_instance_before_the_host_ends`, `strategy_host.rs` `should_name_the_instance_of_a_failed_task`. |
| R-09 | P3 | fixed | `bin/strategy_host.rs` `hold_lock`: a guard pings the connection with the host lock every 10 s and ends the host when it fails or does not answer in 10 s (Docker restarts it, the lock is taken again). Test `should_end_when_the_connection_with_the_host_lock_is_gone`. |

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
Pass 2: the scope is wider than "while locked". `RiskGate::reduces` is `req.reduce_only || ...` in every state
(`account/risk.rs:246-249`), so any reduce-only order skips the instrument whitelist, `max_order_usd`, the position and the leverage
limit (`risk.rs:271`, `risk.rs:287-289`), the host gross screen (`runtime/portfolio.rs:137-139`, `portfolio.rs:196-198`), the health
screen (`runtime/health.rs:169`) and the stale-book refusal (`runtime/core.rs:568`); only rate and collar / band still apply. A
plug-in relies on it: `cvd_div` rests a stop of the full entry size, its replacement and two targets at once
(`strategies/cvd_div.rs:420-423`, `cvd_div.rs:490-505`). The paper clamp holds for all of them (`fillable` =
min(remaining, reduce capacity) `exec/paper.rs:444-451`, no-capacity cancel `paper.rs:529-531`, sweep `paper.rs:677-692`).
Same severity, same before-live fix.

R-05 | P3 (stale data at start) | crates/bot_core/src/bin/strategy_host.rs:418-426 + 459 + 677-685, runtime/host.rs:518-521, 1101,
405 + 1136 | Market data that waits in a connector's channel before the feed task runs is traded on as fresh. `Host::open` subscribes
(`strategy_host.rs:418-426`), then starts the instances one by one (`:459`: tail warm-up per instance `:358`, restore, journal), and
only then `Fleet::add` spawns `run_feed` (`:677-685`, `:580`). Meanwhile events queue in the connector channel (capacity 65 536,
blocking send: `connectors/mod.rs:83`, `mod.rs:368`). `run_feed` stamps `mono` when it reads them (`host.rs:520`), so the age check
`clock.mono() - msg.mono > stale_after` (`host.rs:1101`) passes, and `Late` compares the venue time with the connector's receive time
(`host.rs:405`, `host.rs:1136`), which are both old, so it passes too; the core then re-stamps the event with its own later clock
(`core.rs:395`, `core.rs:659`). Measured on the start of 2026-12-15 14:03:58Z (log): the first runner was built at 14:04:00.39
(cvd-btc), the last at 14:04:01.35 (probe-b), the feed after that, the subscription somewhere after 14:03:58.46 (not logged): the
backlog was about 1 to 2.9 s old against `stale_ms: 2000` of the `mm-*` instances (`config/strategies/mm-eth-fast.yaml:34`). It grows
with every instance that warms up from history and with each restore; the same holds for the batches of `run_late`. Paper effect:
the first seconds after a start quote on books that are older than the rule "older than `stale_ms` is not traded on" allows
(`host.rs:1129-1134`). Fix: judge the age by the receive time (`event.ts_local` against the wall clock) in `Runner::message`, or
drop what the feed reads before its batch started.

R-06 | P3 (paper accuracy) | crates/bot_core/src/platform/runtime/host.rs:1022-1031 + core.rs:568 + exec/paper.rs:540-547 | A
running instance that is killed with `on_kill: flatten` closes at once, also while its book is stale: `obstacle` makes only a
closing-only run wait for a fresh book (`host.rs:1029`), the core lets a reducing order through without fresh data (`core.rs:568`),
and the paper engine fills a market order against its last book whatever its age (`paper.rs:540-547`). After a feed outage the
paper close price, and the P&L booked with it, can be minutes old. Live would fill at the real price, so this is accounting, not
safety. Fix: `Obstacle::NoBook` for every run, as the closing-only one has.

R-07 | P3 (before live) | crates/bot_core/src/platform/runtime/host.rs:1364-1367 + kill.rs:606-624 | The closing orders of a kill
wait for the database like any new order: while earlier results are unsaved (`backlog` not empty) `write_ahead` refuses the
`Flatten` with `storage`, and the enforcer retries with a backoff up to 10 s (`kill.rs:620`). During a database outage a killed
instance cancels its opening orders (cancels never wait, test `host.rs:2211`) but keeps its position until the database is back.
G3 (persist before send) wins over G2 (flatten now); consistent in paper, where the venue is in the same process. A live kill needs a
decision here (e.g. let reduce-only closing orders pass on the journal alone).

R-08 | P3 (G2 gap) | crates/bot_core/src/bin/strategy_host.rs:711-713 + runtime/control.rs:187-192 + strategy_host.rs:84 | Only a
panic inside a strategy callback becomes a kill (`core.rs:477`, `kill.rs:672-677`). A panic anywhere else in a runner (account, paper
engine, e.g. `expect("order exists")` `exec/paper.rs:454`) ends its task; `supervise` then stops the whole host with an error and the
process exits 1. Nothing is stored on the desk, so after Docker's restart (`docker-compose.yml:301`, `restart: unless-stopped`) every
instance, the one that failed included, is admitted and trades again. Not seen happening; listed because the plan's "panic -> kill"
row (G2) covers only half. Fix: on an instance task failure, kill that instance in the desk before the host ends.

R-09 | P3 (guard) | crates/bot_core/src/bin/strategy_host.rs:114-129 + 551 | The host lock that keeps a second host off the same
instances (and so the journal's known limit 2, `ReusedClientId` with two writers) is taken once on a detached connection and never
checked again (`_lock` at `:551`). Its own comment says a database restart releases it (`:115-116`); the host then goes on with new
pool connections, and a second host started after that would also get the lock. Holds while the database stays up and only one
`strategy-host` service exists (compose). Fix: check the lock connection periodically and stop when it is gone.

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
| G2 | pass (a, b); c not applicable in paper | automatic: drawdown / daily loss account/mod.rs:468-500, stale cancel runtime/core.rs:726-733, panic -> kill runtime/kill.rs:672-677; manual: API kill without PIN, clear only with PIN dashboard_api/src/strategies.rs:414-421; persists across restart runtime/restore.rs:151-154, host.rs:673-675. Venue-side cancel-on-disconnect: no venue orders in paper. Pass 2: a runner (not strategy) panic stops the host without a kill (R-08); a kill's flatten waits for the database (R-07). F3-26: R-08 fixed, the failed instance is killed and stored before the host ends. |
| G3 | pass | generation bumped and stored before the core: runtime/restore.rs:477, store.rs:286-293; intents stored before execution runtime/core.rs:506-507, 514-515; journal write-ahead runtime/journal.rs (F3-30). |
| G4 | not applicable in paper | no venue submit exists: the only `impl Execution` is exec/paper.rs:794. Before live: unknown outcomes need `PENDING_UNKNOWN` handling (F3-30 note, known limit 1). |
| G5 | pass for the paper account; venue reconciliation not applicable | runtime/restore.rs:463-468 (reconcile + plan, refuse and kill on mismatch), restore.rs:453-458 (journal recover); the strict check found the real bug of F3-33. |
| G6 | not applicable in paper | no live path: exec/paper.rs:794 sole Execution; bin/strategy_host.rs:544 runs with `ExecutionMode::Paper`. Stage ledger stays docs/ROLLOUT.md. |
| G7 | not applicable for orders; market data side pass | no venue orders; order rate below limits in the gate account/risk.rs:257-266; stale / lagged data stops quoting runtime/host.rs:1101-1109, host.rs:1201. REST budget of the terminal backfill is S-04b, not F3. Pass 2: the connector backlog of a start passes as fresh (R-05, about 1-3 s measured). |
| G8 | pass for staleness and ordering | monotonic host clock runtime/host.rs:309-320; never-backwards core clock runtime/core.rs:395; venue offset from pf_clock runtime/source_pf.rs:296. Signed requests / recvWindow not applicable (no keys). |
| G9 | pass | no exchange keys anywhere in the host; JWT_SECRET and CONTROL_PIN from the environment and checked at start bin/strategy_host.rs:541-544. See F3-security.md. |
| G10 | pass for the decision log; alert routes not re-tested here | every input, intent, refusal, action and exec is recorded runtime/core.rs:393, 507, 525, 598, 607; kill alerts via the desk runtime/kill.rs:672-685; digest of the decision log runtime/core.rs:360. |
| G11 | partial: L1, L2 (unit + golden, F3-26), L3 pass; L4 open | research/f3_parity/REPORT.md:167 (L3 passed, tolerances unchanged REPORT.md:165); L2 golden rerun done in F3-26 (99.9981 %, PASSED, R-01); L4 live needs F3-V03 (owner's PIN). |

## What F3-V03 would cover

F3-V03 (L4 live parity, waits for the owner's PIN) closes the open part of G11. It does not touch R-01 (a replay run, no PIN needed),
R-02, R-03 or R-04.

## Checked in pass 2 and found sound

- Runner order: every input, the resumes and the host's denials go through `Runner::input` and are captured there
  (`host.rs:1207-1270`); `collect` writes rows only for refusals that were written ahead (`host.rs:1300-1309`); `write_ahead` refuses
  while results are unsaved (`host.rs:1365-1367`); `flush` keeps the backlog in order and only the newest snapshot (`host.rs:995`,
  `host.rs:1386-1406`). The desk is read per order in `denial`, so a kill holds before the core hears of it (`host.rs:1329-1362`,
  `kill.rs:725-737`); the host gross reservation covers the step's passed orders together (`portfolio.rs:136-151`, worst side with
  resting remaining size `portfolio.rs:181-221`).
- Closing-only restart (F3-33c item 3): the control channel only ever sends `Stop` (`control.rs:99`), so a closing run, which never
  gets `Start` (`host.rs:921-924`), cannot trade; `denial` refuses whatever does not reduce (`host.rs:1333-1335`); the restore of a
  closing start closes every order, acknowledged ones too (`restore.rs:336-337`) and keeps the old strategy snapshot
  (`restore.rs:192-198`). Tests: `tests/strategy_restore.rs:976` (killed position closed, strategy never called, trades again once
  cleared) and `:1002` (dies after write-ahead or after the fill: no second close, statuses filled / rejected / filled). Ignored
  tests (scratch Postgres), not run by this review.
- Journal (F3-30): `recover` (`journal.rs:263`) runs inside `begin_journaled` before the account is loaded (`strategy_host.rs:370`),
  and the file is truncated only afterwards when the storage is built (`strategy_host.rs:390`, `journal.rs:442`); a torn last line is
  ignored, a broken earlier one refuses the start (`journal.rs:129-151`); results wait for their rows (`journal.rs:427-433`); a
  `ReusedClientId` in the background sets a fault that refuses new orders (`journal.rs:386-392`, `journal.rs:415-417`), with no row
  claimed for it (`host.rs:1373`). Not enabled in `config/strategies.yaml` today. Known limit 2 rests on the host lock, see R-09.
- Capture replay: frames `Input` / `Storage` / `Screened` map one to one onto `step` / `resume_screened` (`replay.rs:251-268`); the
  header carries instruments, fees and the start state (`capture.rs:33-55`, `replay.rs:244-248`); a warmed-up run is refused
  (`replay.rs:243`).
- `source_md.rs`: books arrive at `md_book.ts`, prints at `recv_ts` (`source_md.rs:116-123`), trades in a total order
  (`source_md.rs:217`). Read-only query, golden 2026-11-23 03-04Z: `md_book` `recv_ts - ts` = +36..+51 ms per venue, `md_trades` binance
  -0.367 s (host clock behind): both streams run on the same host clock, books ms-scale early, the class of R-04.
- Plug-ins, line by line: no look-ahead found. `grid` acts on books, fills and its 1 s timer only (`grid.rs:669-697`); its
  reduce-only exits are sized against the position (`grid.rs:511`) and its cap counts resting opening orders (`grid.rs:514`).
  `cvd_div` decides on the print that closes a bar and enters on the next event (`cvd_div.rs:511-530`); the book it reads then is that
  event's (`core.rs:672-712` applies the book before the event is queued). `pairs` judges a minute in its timer, which the core fires
  before the input that crossed the minute (`core.rs:431-447`), so the close is the last print before the boundary, and the model is
  fitted on the bars before it (`pairs.rs:325-357`). `probe` is a single order with cancel and close (`probe.rs:146-190`). After a
  closing run every plug-in reconciles its restored memory with the account (`grid.rs:350-370`, `cvd_div.rs:627-641`,
  `pairs.rs:529-544`, `probe.rs:146-158`).

## Not covered by this review

`records.rs` (API read side) and `health.rs` beyond `screen` / `trouble`; the ignored scratch-database tests were read, not run. No test
was run by either pass.
