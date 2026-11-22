## Verification - review round 2 fix loop (reviewer, opus, read-only)

Scope: round-2 P1s R-20..R-23 (b056e96, 79d452e, d7457b7), S-01 (7229359), S-02 (868b2cb), D-01/D-02 (43b046d); regression scan `git diff 2a61f7a..HEAD -- crates dashboard docker-compose.yml config` (HEAD d3faacc). Date 2026-11-23. No product code, STATE, plan or REVIEW changed; no control action pressed (the PIN modal was opened and closed with Esc / Cancel only).

### P1 status

| id | status | evidence (code + test, original attack retried) |
|---|---|---|
| R-20 fills lost in the kill window | CLOSED | Fills now go through a process-lifetime forwarder independent of the router: `crates/bot_core/src/routing/router.rs:397-435` (`spawn_fill_forwarder` -> `fill_tx` + `fill_persist_tx`), wired before trading starts at `crates/bot_core/src/main.rs:121-123`. The router keeps only its own risk subscription (`router.rs:108-130`). Cancel latency: the supervisor polls every 20 ms (`supervisor.rs:37-38`) and runs cancel-until-flat concurrently with the task stop (`supervisor.rs:277-281`), then a second sweep (`:283`). The reconciler wakes on the kill (`reconciler.rs:89-97`). Original attack inverted: `router.rs:996-1028` (router exits on kill, resting order fills, fill reaches both `fill_tx` and `fill_persist_tx`) passes; `reconciler.rs:205` passes. Resume reload sees those fills: writer flush is 100 ms (`config/config.yaml:127`). |
| R-21 kill waits on the DB | CLOSED | `trip_kill` records the reason and raises the flag first; the row is written on a background task (`supervisor.rs:339-353`), each attempt bounded at 2 s, retried, CRITICAL after 3 failures (`supervisor.rs:372-415`). Manual kill does the same (`dashboard_api/src/rest_handlers.rs:206-212, 249-277`). Pool `acquire_timeout` is 2 s (`persistence/db.rs:54-61`). CREATED is bounded at 500 ms and fails closed (`router.rs:61, 319-333`). ACK/REJECT/CANCEL are written off the hot path (`router.rs:338-344`, `persistence/order_events.rs` `spawn_event_writer`). Attack retried with a hanging store: `supervisor.rs:620-641` (flag + venues flat < 200 ms), `rest_handlers.rs:373` (kill handler < 200 ms), `router.rs:590-615`, `supervisor.rs:710-734`, `db.rs:346`. All pass. |
| R-22 daily-loss baseline after restart | CLOSED | `risk_state` row per symbol (`persistence/repositories/risk_state.rs`, migration 011), written by the publisher (`main.rs:538-545, 581-594`), loaded with the fills (`restore.rs:133-135`) for restart and clear-kill resume (`supervisor.rs:96-102`). `restore_baselines` / lazy day start (`risk/manager.rs:281-343`) means the day never starts at cost. Both reviewer attacks inverted: `manager.rs:630-646` (carry @2000, midnight 1880, now 1870 -> -25, no kill at boot, same drawdown) and `manager.rs:651-665` (carry @1800, close 2000, now 1870 -> -325 -> `daily_loss_pct` kill). Also `restore.rs:314`, `manager.rs:669-721`. All pass. The developer's M43/M45 (restore skipped / stored day ignored) are killed. |
| R-23 kill/resume wiring untested | CLOSED | `Supervisor`, `start_trading`, `trip_kill`, `trip_on_trigger` moved into `crates/bot_core/src/supervisor.rs` with injected `TradingFactory` / `StateLoader` / `KillStore`. `main.rs:136-177` is now wiring only. 10 tests at `supervisor.rs:554-734`. I re-ran the mutations myself in a scratch clone (`scratchpad/vr2mut.mjs`): M25 persisted kill ignored -> KILLED; M26 resume without reconcile -> KILLED; M27 halt never persists -> KILLED (4 tests); M28 startup reconcile skipped -> KILLED; M37 no command drain (R-24) -> KILLED; base 10/10 green. |
| S-01 permissive CORS + committed secret + PIN | CLOSED (code); residual P2 below | `CorsLayer::permissive()` is gone. There is an allowlist (`dashboard_api/src/lib.rs:127-135`) and an outermost guard (`lib.rs:140-158`, layered at `:172-173`): a Host not on the list gets 403, and a non-OPTIONS request with a foreign Origin (POST, /ws) gets 403. Lists are in `config/config.yaml:135-159`. Compose no longer has secret literals; they are required from `.env` (`docker-compose.yml:48-50, 77-79`). Boot rejects weak secrets (`bot_core/src/config.rs:344-393`, applied `:454-458`; tests `config.rs:849-882`). Live attack retried on the running stack (8080 and 8081): preflight from `http://evil.example` -> 200 with **no ACAO**; dashboard origin -> ACAO `http://localhost:3300`; `POST /api/login` with Origin evil -> **403**; `Host: evil.example` -> **403**; WS upgrade with Origin evil -> **403**; plain `GET /api/health` -> 200. The dashboard is not broken: headless UI login through the browser worked, 265 WS frames, 0 responses 401/403. |
| S-02 0.0.0.0 ports, default creds | CLOSED | Every port is published on `127.0.0.1` (`docker-compose.yml:17, 33, 59, 88, 108, 118, 125`). `POSTGRES_PASSWORD`, `REDIS_PASSWORD` and `GRAFANA_PASSWORD` use `:?` with no default (`:12, 30, 127`). Redis has `--requirepass` (`:31`). `docker compose ps`: all 7 services show `127.0.0.1:` only. |
| D-01 TopBar clips KILL | CLOSED | Headless at 375/768/1440/1600: page scrollWidth == innerWidth, header scroll == client width, 0 clipped items. Pause/Kill right edges are 363/756/1428/1588 against widths 375/768/1440/1600. Net PnL and Position are visible at every width. Shots: `scratchpad/vr2-topbar-{375,768,1440,1600}.png`. |
| D-02 modal focus | CLOSED | Pause modal opened with Enter: the PIN input has focus, and HEADER/NAV/MAIN plus every other body child are `inert`. Tab x10 and Shift+Tab x4 stay inside the dialog. Esc closes it and focus returns to the Pause button, with 0 `[inert]` left. Cancel does the same. Shot: `scratchpad/vr2-modal-1440.png`. |

### New findings from the fix diff (no new P0/P1)

Specific checks:
- **Supervisor respawn races.** No double router: the old tasks are stopped or aborted before the halted wait, and exactly one respawn is tested (`supervisor.rs:644-657`). Queued commands are drained at the kill and at the resume (`:285, :311`). A Place in flight when a task is aborted is caught by the post-stop sweep (`:283`) and by the resume reconcile (`:306`).
- **Background persist vs clear-kill.** Writes and clear are serialized by `persist_lock` (`halt.rs:270, 288`). A write that starts after the clear writes nothing (test `halt.rs` `should_write_nothing_when_persist_runs_after_clear_kill`). The retry loops stop once not killed (`supervisor.rs:409`, `rest_handlers.rs:268-271`).
- **Host/Origin guard.** Verified against the live dashboard above.
- **MM_DEV_INSECURE.** `check_secrets` refuses `dev_insecure` with `ExecutionMode::Live` before any other check (`config.rs:350-354`, test `config.rs:879-882`). The mode comes only from the yaml and has no env override (grep). It is applied in `load_from` before `validate`.

R-37 | P2 | `.env` (local, running stack) | The bots run with `MM_DEV_INSECURE=1`: both containers log `CONTROL_PIN is weak: one repeated character`, and UI login still accepts `admin`. JWT_SECRET was rotated (no warning), so tokens can no longer be forged from the old committed literal. With the guard and loopback-only ports, the S-01 drive-by and LAN paths are closed. Only a local process can still log in with admin/000000. Fix: the user sets a non-trivial PIN and a new password hash in `.env` and drops `MM_DEV_INSECURE` (operator action, not code).

R-38 | P3 | `crates/bot_core/src/main.rs:571-573`; `crates/dashboard_api/src/halt.rs:284-293` | Race between the publisher's "killed without reason -> record GENERIC" path and clear-kill. The publisher reads `is_killed()` = true. In the gap before its `record()` call, clear-kill sets `info = None`, so the publisher records GENERIC again and persists it. The bot is then running with an in-memory halt reason and a kill row, and the next restart starts HALTED. It needs a gap of microseconds, and the direction is fail-safe. Fix: do the `is_killed` check and the record under one lock (e.g. `halt.record_if(|| flag)`), or skip GENERIC refinement when `info` is None.

R-39 | P3 | `crates/bot_core/src/supervisor.rs:386`; `crates/dashboard_api/src/halt.rs:270-272` | When a kill-store write times out, the in-flight INSERT is dropped on the client side, but the server may still commit it after a later clear-kill DELETE. The result is a stale kill row, so the next restart starts halted. This needs a DB that hangs for more than 2 s, and the direction is fail-safe. Fix (optional): `clear` also deletes rows with `at <=` the cleared kill's time, or `save` carries a generation id.

R-40 | P3 | `crates/dashboard_api/src/rest_handlers.rs:236-277` vs `crates/bot_core/src/supervisor.rs:43-48, 372-415` | The persist-with-retry loop is written twice, with different constants (5 s / 2 s timeout, 2 s / 1-5 s retry). Fix: one helper in `dashboard_api::halt` used by both.

R-41 | P3 | `crates/bot_core/src/supervisor.rs:654, 667, 689` | Some supervisor tests use fixed sleeps (150-300 ms, "cancel sweeps done") and a 200 ms wall-clock bound (`:631-640`). They pass today but can flake on a loaded CI runner. Fix: wait on an observable condition (sweep counter / run mode) instead of sleeping.

No H-task is proposed because there is no new P0/P1. Log R-37 as a user action, and R-38..R-41 in `docs/plan.md` as P2/P3.

### Commands run (output tails)

```
$ cargo test --workspace                      (host, HEAD d3faacc)
bot_core       test result: ok. 281 passed; 0 failed
mm_bot / hash_password                     0 tests
dashboard_api  test result: ok. 39 passed; 0 failed
shared_core    test result: ok. 36 passed; 0 failed
EXIT=0

$ cargo clippy --workspace --all-targets -- -D warnings
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.73s
EXIT=0

$ cd dashboard && npx tsc --noEmit && npx next lint
TypeScript: No errors found        TSC_EXIT=0
Errors: 0 | Warnings: 0            LINT_EXIT=0

$ node scratchpad/vr2mut.mjs scratchpad/vr2      (fresh clone of HEAD, cargo test -p bot_core --lib supervisor)
M25 persisted kill ignored: KILLED (should_spawn_nothing_and_stay_halted_when_a_persisted_kill_is_active)
M28 startup reconcile skipped: KILLED (should_halt_before_the_first_quote_when_startup_reconcile_finds_an_unknown_order)
M27 halt_trading never persists: KILLED (4 tests)
M26 resume without reconcile: KILLED (should_re_halt_when_resume_reconcile_finds_an_unknown_order)
M37 no drain anywhere: KILLED (should_not_hand_pre_kill_commands_to_the_respawned_router)
BASE: test result: ok. 10 passed; 0 failed

$ docker compose ps
marketmaking-bot-1 Up 127.0.0.1:8080->8080/tcp   marketmaking-bot-btc-1 Up 127.0.0.1:8081->8080/tcp
marketmaking-dashboard-1 Up 127.0.0.1:3300->3000/tcp   grafana 127.0.0.1:3001   prometheus 127.0.0.1:9090
redis 127.0.0.1:6380   timescaledb (healthy) 127.0.0.1:5434

$ curl (8080 and 8081, identical)
preflight evil: 200, no ACAO | preflight dashboard origin: 200, ACAO http://localhost:3300
POST login Origin evil: 403 | GET health Host evil: 403 | WS upgrade Origin evil: 403 | GET health: 200 {"paper_mode":true,"halted":false,...}

$ python scratchpad/vr2_ui.py   (headless Chrome, UI login "admin", no control confirmed)
UI login + WS: ws_frames=265 403/401 responses=[] console errors=[404 (pre-existing D-12)]
TopBar@375/768/1440/1600: scrollW == width, clipped=[]  (Kill right 363/756/1428/1588)
modal: focus INPUT:password, HEADER/NAV/MAIN inert; Tab x10 / Shift+Tab x4 inside; Esc -> focus Pause, inert 0; Cancel -> focus Pause
```

Checked: 8/8 round-2 P1s, 4/4 requested regression areas. SPEC ACs were not re-walked (scope: fix-loop verification).

### Trap-worthy
- **A test that pins CRLF-sensitive patterns**: mutation scripts on a Windows clone must normalize `\r\n`, or they report "pattern not found" and look like "survived". (2026-11-23, MarketMaking verify-r2)
- **Background "persist the kill" plus "re-record a generic reason while killed"** can resurrect a kill row right after clear-kill. Check the flag and record the reason atomically. (R-38)

Exit P0=P1=0: YES
