# Runbook - MM Bot (paper)

Operator guide for the Docker Compose stack. **Paper only**: `execution.mode: "paper"`, no exchange keys, no live venue calls. The project is paper-ready, not live-ready (see "Paper limits" below). Written from the code at `develop`; the read-only procedures were walked on the running stack (evidence in section 13); the state-changing ones of the bots were drilled on paper (section 13, last row).

Two bot processes, one per pair: `bot` = ETH/USDT on `127.0.0.1:8080`, `bot-btc` = BTC/USDT on `127.0.0.1:8081`. Everything below applies to each independently: a kill on one does not touch the other (kill state is stored per symbol).

## 1. First start

1. `cp .env.example .env` (the file is git-ignored; never commit it).
2. Fill every required variable. Compose refuses to start while one is empty (`${VAR:?}`).

| Variable | What to put there | How to make it |
|---|---|---|
| `POSTGRES_PASSWORD` | TimescaleDB password (also embedded in the bots' `DATABASE_URL` by compose) | `openssl rand -hex 24` |
| `REDIS_PASSWORD` | Redis `requirepass` (compose injects it into the bots' `REDIS_URL`) | `openssl rand -hex 24` |
| `GRAFANA_PASSWORD` | Grafana admin password | `openssl rand -hex 24` |
| `JWT_SECRET` | HS256 signing key of dashboard tokens, at least 32 bytes, not starting with `dev-`, not containing `change-me` / `changeme` | `openssl rand -hex 32` |
| `CONTROL_PIN` | PIN for PAUSE / UNPAUSE / KILL / CLEAR-KILL, 6+ characters, not one repeated character, not `123456` `654321` `012345` `123123` `121212` | choose 6+ digits |
| `AUTH_PASSWORD_HASH` | Argon2 hash of the dashboard login password | `cargo run -p bot_core --bin hash_password -- '<your-password>'` |

`AUTH_PASSWORD_HASH` contains `$`. In `.env` wrap it in **single quotes** (`AUTH_PASSWORD_HASH='$argon2id$v=19$m=19456,...'`) or Compose interpolates it and the login breaks. `hash_password` prints the hash on stdout; the hash is not a secret you can reverse, but keep it out of chat and logs anyway.

The bot refuses to boot with a weak `JWT_SECRET` / `CONTROL_PIN` (it exits with a config error naming which one).

3. `docker compose up -d --build` (first build compiles the Rust workspace and the dashboard; several minutes).
4. Check: `docker compose ps` (all services Up, `timescaledb` healthy), `curl -s localhost:8080/api/health` and `curl -s localhost:8081/api/health` both return `"status":"ok"`, dashboard at `http://localhost:3300` (override port with `MM_DASHBOARD_PORT`). Log in with the password you hashed.

`MM_DEV_INSECURE=1` (optional line in `.env`): lets the bot boot with the weak values above (for example PIN `000000`) and logs a loud WARN per weakness. It exists only for local paper development. **Remove it** (and rotate to a real password, PIN and JWT secret) before anything other than your own machine can reach the stack. It is rejected outright when `execution.mode` is `live`. A stack that still has it set is running with a guessable PIN: anyone who can reach port 8080 with a valid login token can kill or clear-kill the bots. Ports are published on `127.0.0.1` only, which limits that to local users and processes, but it is not a substitute for a real PIN.

Other optional variables (names only; see `.env.example`): `RUST_LOG`, `CONFIG_PATH`, `POSTGRES_USER`, `POSTGRES_DB`, `MM_TSDB_PORT`, `MM_REDIS_PORT`, `MM_DASHBOARD_PORT`. `MM_SYMBOL` is set by compose for `bot-btc`. `MM_MAX_CLOCK_DRIFT_MS` is read by the bot (default 30000) but compose does not pass it through, so changing it needs a `docker-compose.yml` edit.

If you change the dashboard port or serve it from another host, add the new origin and host to `dashboard.allowed_origins` / `dashboard.allowed_hosts` in `config/config.yaml`, otherwise the API answers 403 (foreign `Host` or `Origin`). Requests without an `Origin` header (curl, health probes) are not origin-checked but still need the JWT and PIN for control actions.

## 2. Start / stop

| Action | Command | Effect |
|---|---|---|
| Start everything | `docker compose up -d --build` | Builds if needed; bots wait for a healthy database |
| Status | `docker compose ps` | |
| Stop everything | `docker compose stop` (keeps containers and data) or `docker compose down` (removes containers, **keeps volumes**) | Graceful: SIGTERM, bot cancels its paper orders and exits |
| Restart one bot | `docker compose restart bot` / `bot-btc` | Graceful; see section 6 for what is restored |
| Rebuild after a code change | `docker compose up -d --build --no-deps bot` (or `bot-btc`, `dashboard`) | `--no-deps` avoids recreating Redis/Timescale |
| Delete all data | `docker compose down -v` | **Destroys** fills, history, kill state. Never run without deciding that on purpose |

A graceful stop (SIGTERM / `docker stop`) is not a kill: the shutdown flag is raised before the kill flag, so no kill row is written and the next start trades normally.

Config changes (`config/config.yaml`) need a bot restart, not a rebuild (the folder is mounted read-only into the container).

## 3. Every way the bot gets halted

"Halted" = kill switch active: quoting stops, all paper orders are cancelled (repeated until every venue reports zero open orders, up to 10 passes), and the halt is written to the `kill_state` table with its reason. Market data, P&L, the API and the dashboard keep running, so you can see the frozen book.

| # | Trigger | Reason text shown (dashboard top bar, `/api/health`, `kill_state.reason`) | Notes |
|---|---|---|---|
| 1 | Dashboard KILL (PIN) | `manual kill (dashboard)` | Flag is raised first and the DB write follows in the background; a hung database never delays the halt |
| 2 | REST `POST /api/control/kill` | `manual kill (dashboard)` | Same handler as 1 (section 4) |
| 3 | Daily loss | `daily_loss_pct: loss 312.00 > limit 300.00 (3% of 10000)` | Limit = `risk.capital_usd` x `risk.daily_loss_pct`; equity-based, day re-bases at UTC midnight |
| 4 | Max drawdown | `max_drawdown_pct: drawdown 20.40% > limit 20.00%` | From peak equity, `risk.max_drawdown_pct` |
| 5 | All venues down | `all_venues_down: no market data from any venue for 31s (limit 30s)` | All of Binance/Coinbase/Kraken without book updates for more than `risk.all_venues_down_kill_secs` (default 30, range 1..3600). One or two venues down does not kill; the bot quotes on the rest |
| 6 | Clock drift | `clock drift -45000 ms: local clock is behind the exchanges (limit 30000 ms)` | Local clock vs exchange trade timestamps, limit `MM_MAX_CLOCK_DRIFT_MS` (default 30000 ms). The known Docker VM offset (about -9 s) stays under it |
| 7 | Startup reconcile mismatch | `startup reconciliation mismatch: <venue> holds unknown open order <id>` or `... open orders unreadable: ...` | Before the first quote the venues must hold no unknown order; a venue that cannot be queried also halts |
| 8 | Resume failed | `resume failed: <error>` | After clear-kill the state reload or the reconcile failed; the bot re-halts instead of trading |
| 9 | Persisted kill at boot | the stored reason | A kill row exists: the bot starts HALTED and spawns no trading tasks |
| 10 | Kill store unreadable at boot (fail closed) | `kill store unreadable (<err>): starting halted (clear-kill after the store is back)` or `kill store unavailable (database not reachable): starting halted ...` | Database down or unreadable at start = the bot starts halted rather than guessing |
| 11 | Daily-loss or drawdown breach seen first by the router's pre-trade check | `kill switch triggered` (generic), replaced within a second by the specific text of rows 3-4 | Same trigger as 3-4, two observers |

The first recorded reason wins: a later trigger does not overwrite the root cause, except that the generic text is replaced by a specific one.

The runtime reconciler (every `reconciler.interval_secs`, default 5 s) only raises Reconciliation alerts for orders older than 60 s or with an invalid remaining size; it does not halt. Mismatch halts happen at startup and at resume (rows 7, 8).

PAUSE (PIN): sets mode `Paused`; the engine cancels the resting orders on all venues and posts nothing until UNPAUSE. Pause is in memory only: a restart comes back `Running`. A pause is refused while a kill is active.

## 4. Kill, pause and clear-kill from the command line

Needs a login token and the PIN. Replace the placeholders; do not paste real values into shared logs. Use the bot you mean: `8080` ETH, `8081` BTC.

```bash
TOKEN=$(curl -s localhost:8080/api/login -H 'Content-Type: application/json' \
  -d '{"password":"<dashboard-password>"}' | sed -E 's/.*"token":"([^"]+)".*/\1/')
curl -s localhost:8080/api/control/kill       -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d '{"pin":"<PIN>"}'
curl -s localhost:8080/api/control/pause      -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d '{"pin":"<PIN>"}'
curl -s localhost:8080/api/control/unpause    -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d '{"pin":"<PIN>"}'
curl -s localhost:8080/api/control/clear-kill -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d '{"pin":"<PIN>"}'
```

Answers: `{"ok":true,"mode":"Killed"}`; wrong PIN `{"ok":false,...,"message":"Incorrect PIN"}` (state unchanged); `clear-kill` when nothing is killed `"Kill switch is not active"`; `unpause` during a kill `"Kill switch active - use clear-kill"`; 401 without a valid token; 403 for a foreign `Host`/`Origin`. Tokens last `dashboard.jwt_expiry_secs` (3600 s).

Last-resort stop that needs no login: `docker compose stop bot bot-btc`. The paper orders are cancelled on shutdown. This is a stop, not a persisted kill: `docker compose start` trades again.

## 5. What a halted bot looks like, and how to clear it

Signs:
- Dashboard top bar shows **HALTED** with the reason, a red kill indicator, and a **Clear kill** button.
- `curl -s localhost:8080/api/health` returns `"halted":true`, `"mode":"Killed"`, `halt_reason`, `halted_at`.
- Fills and `order_events` stop for that symbol; the other pair keeps trading.
- Logs: `docker compose logs bot | grep -i "kill\|halt"` shows `kill: every venue reports 0 open orders` and `kill switch active: trading halted, all orders cancelled (clear-kill to resume)`. After a restart: `starting HALTED: persisted kill is active (clear-kill to resume)`.
- Database: `SELECT symbol, reason, killed_at FROM kill_state;` (section 8).
- If a cancel did not reach flat, a CRITICAL alert `KILL: open orders remain after N cancel passes` appears. If the database could not store the kill, a CRITICAL alert `KILL NOT PERSISTED ...` appears: trading is halted but a restart would not stay halted. Fix the database first.

**Clearing a kill** = dashboard **Clear kill** (PIN modal) or `POST /api/control/clear-kill` (section 4). The bot then reloads fills and risk baselines, reconciles with the venues, and respawns quoting, router and reconciler. If the reload or the reconcile fails, it re-halts with `resume failed: ...` and the kill row stays.

**Do not clear until the cause is understood.**

| Reason | Check before clearing |
|---|---|
| manual kill | You decided to resume. Nothing else to check |
| daily loss | Look at the P&L page and fills. A still-breached daily loss **re-kills right after clear-kill**. The limit re-bases at UTC midnight; or review whether the loss is real (paper fills are optimistic, see below) before changing any limit. Raising a limit is your decision, never a quick fix |
| max drawdown | Drawdown is from peak equity and does not reset at midnight. Clearing with the drawdown still above the limit re-kills at once |
| all venues down | Confirm the market-data feeds are back: Health page shows the three venues Connected; `docker compose logs bot` has no reconnect storm. Check the host network |
| clock drift | Fix the host/VM clock first (`docker compose logs bot \| grep -i "clock offset"`), otherwise it re-kills. On Docker Desktop restart the VM or WSL to resync |
| startup reconcile mismatch | Paper venue orders live in the bot's memory, so this normally follows a crash with orders resting; the supervisor cancels orphans (cancel-until-flat) when halted. Read `kill_state.reason`, confirm the venue shows zero open orders in the logs, then clear |
| resume failed / store unreadable | Fix the database (`docker compose ps`, `docker compose logs timescaledb`), then clear |

A clear-kill with a wrong PIN changes nothing. A clear-kill when the DB cannot delete the row fails with `Could not clear the kill: ...` and the bot stays halted.

## 6. Restart and restore behaviour

On every start (and on clear-kill) the bot restores state from TimescaleDB, per symbol:

- **Fills across days**: all persisted fills of the symbol are loaded. Fills before today's UTC midnight only seed position and lots (inventory carries over); today's fills also drive daily P&L, fees and the dashboard counters. Log line: `restored persisted fills ... carryover_fills=N todays_fills=M`.
- **Baselines**: day-start equity and peak equity are read from `risk_state` (written by the risk publisher), so daily loss and drawdown continue instead of resetting. Without a row for today the day starts at the first real mark. A capital change (`risk.capital_usd`) shifts both.
- **Kill**: a row in `kill_state` keeps the bot halted across restarts until clear-kill (section 5). A graceful stop leaves no row.
- **Not restored**: PAUSE (comes back Running), resting paper orders (the paper venue lives in the process; a restart starts with none), the in-memory chart history (re-filled from the history API).
- **Database unreachable at start**: the bot does not trade blind. The kill store cannot be read, so it starts halted (row 10 in section 3); it also logs `running WITHOUT persistence`. Restore the database, then clear-kill.
- First day after upgrading across the baselines change counts daily loss from the deploy time, not from midnight.

Dashboard counters (header FILLS, Fills Feed) are seeded from today's fills and the history endpoints, so they survive a restart.

## 7. Rotating passwords and secrets

Always edit `.env` (never `docker-compose.yml`) and verify with `docker compose config -q` (prints nothing and exits 0 when valid). Do not run `docker compose config` without `-q` in a shared terminal: it prints the expanded secrets.

| Secret | Procedure | Side effects |
|---|---|---|
| `POSTGRES_PASSWORD` | Postgres applies it only on an **empty** volume. On a live stack: run the `ALTER USER` command from README "Credentials", put the same value in `.env`, then `docker compose up -d bot bot-btc` so the bots get the new `DATABASE_URL` | Bots restart gracefully; psql helpers keep working since they read the container env |
| `REDIS_PASSWORD` | Change `.env`, `docker compose up -d redis bot bot-btc` (Redis `requirepass` is read at start) | Redis data (AOF) kept |
| `GRAFANA_PASSWORD` | Run the `grafana cli admin reset-admin-password` command from README, then update `.env` | |
| `JWT_SECRET` | Change `.env`, `docker compose up -d bot bot-btc` | All dashboard sessions are signed out; log in again |
| `CONTROL_PIN` | Change `.env`, `docker compose up -d bot bot-btc` | Takes effect after the bots restart |
| Dashboard password | New `hash_password` output into `AUTH_PASSWORD_HASH` (single quotes), `docker compose up -d --no-deps terminal`, and `bot bot-btc` only if they are meant to run | |

Recreating a bot is a graceful restart: it stays running afterwards unless a kill row exists, in which case it comes back halted.

## 8. Logs and where to look

| What | Where |
|---|---|
| Bot logs | `docker compose logs -f --tail 200 bot` / `bot-btc` (`RUST_LOG` in `.env`, default `info`) |
| Database / Redis / dashboard logs | `docker compose logs timescaledb` / `redis` / `dashboard` |
| Alerts | Dashboard Alert Log panel and Health page; persisted in the `alerts` table; `GET /api/history/alerts?hours=N` (JWT) |
| Order lifecycle | `order_events` table: `CREATED` is written before the venue call, then `ACK` / `REJECT` (with reason) / `CANCEL` |
| Venue health | Health page; `venue_health` table |
| Halt state | `/api/health` (no login), `kill_state` table |
| Metrics | Prometheus (`:9090`) only scrapes itself today: the bot has no metrics endpoint. Grafana (`:3001`) has no dashboards provisioned |

**Trading alerts** (`bot`, `bot-btc`; section `alerts` of `config/config.yaml`, read at start). They only inform: nothing is halted, cancelled or resized. Each comes once and again only after its cause has gone (position and loss: below 90% of the threshold; latency: below 90% of it; no fills: a fill). A paused or killed bot raises none, and after a resume or restart what still holds is told again. `strategy-host`, `terminal`, `pm-bot` and `arb-bot` have no such rules.

| Message starts with | Severity, kind | Means | Key (default; `0` = off) |
|---|---|---|---|
| `position near limit` | WARNING, RiskWarning | net position uses this share of the position limit | `position_share` (0.80) |
| `daily loss near limit` | WARNING, RiskWarning | this share of the daily-loss kill limit is lost | `daily_loss_share` (0.80) |
| `venue latency high` | WARNING, VenueError | order latency above the limit for this long; live only, never raised in paper mode | `venue_latency_ms` (200), `venue_latency_secs` (60) |
| `no fills for` | WARNING, System | no fill on any venue in this many minutes of quoting | `no_fill_mins` (30) |

Database shell (read-only queries; the container knows the credentials):

```bash
Q() { docker compose exec -T timescaledb sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -c "$1"' sh "$1"; }
Q "SELECT symbol, reason, killed_at FROM kill_state;"
Q "SELECT symbol, day, day_start_equity, peak_equity, capital_usd FROM risk_state;"
Q "SELECT symbol, count(*) FROM fills GROUP BY symbol;"
Q "SELECT symbol, event, count(*) FROM order_events WHERE ts > now() - interval '5 minutes' GROUP BY 1,2 ORDER BY 1,2;"
Q "SELECT severity, kind, left(message,60), ts FROM alerts ORDER BY ts DESC LIMIT 5;"
```

Tables: `fills`, `quotes_sent`, `signals`, `daily_pnl`, `alerts`, `venue_health`, `pnl_snapshots`, `kill_state`, `order_events`, `risk_state` (created by migrations at start). `fills_archive` and `pnl_snapshots_archive` are **not** migrations: they hold paper history moved aside by hand (`docs/ops/archive-btc-pnl-snapshots-2026-11-22.sql` and the BTC fills move of 2026-11-22). The bot never reads them.

Back up: `docker compose exec -T timescaledb sh -c 'pg_dump -U "$POSTGRES_USER" -Fc "$POSTGRES_DB" -f /tmp/mm.dump'` then `docker compose cp timescaledb:/tmp/mm.dump ./mm.dump` (dump inside the container; redirecting binary output through PowerShell corrupts it). Delete `/tmp/mm.dump` in the container afterwards.

Daily backup (S1-O08): the `backup` compose service runs `scripts/backup.sh loop`, which does `pg_dump -Fc` every day at 03:15 UTC (`MM_BACKUP_AT_UTC` in `.env` to change) into `./backups/mm_<UTC timestamp>.dump` (gitignored; written as `.part` and renamed when complete) and keeps the 7 newest. One run now: `MSYS_NO_PATHCONV=1 docker compose exec -T backup sh /scripts/backup.sh` (the prefix is for Git Bash on Windows). Check: `ls -la backups`, `docker compose logs backup`. The dumps live on the same disk as the database, so copy `./backups` elsewhere for real protection. Restore with the drill below, using a file from `./backups` as `mm.dump`.

Data lifecycle (migration `20260101000014_lifecycle`): Timescale compresses chunks older than 1 day for `signals`, `alerts`, `quotes_sent`, `venue_health`, `pnl_snapshots`, `fill_markouts`. Retention drops: `signals` 30 d, `fill_markouts` 30 d, `alerts` 90 d, `pnl_snapshots` 90 d. `order_events` is a plain table (unique index on `client_order_id`), so a daily user job `mm_prune_order_events` (03:30 UTC) deletes rows older than `keep_days` (7 since migration `20260101000016_review_s1`) in batches of 50 000 rows with a COMMIT between batches, using the new `idx_order_events_ts` index. Why 7 d: the table grows about 136 000 rows/h (3.3 M rows/day, about 270 B/row), so 30 d would be about 98 M rows / 26 GB against a database of under 1 GB today, and one big delete would spike WAL and bloat. 7 d is about 6 GB. `fills` are kept forever and are not compressed. Inspect: `SELECT job_id, proc_name, hypertable_name, schedule_interval, next_start FROM timescaledb_information.jobs WHERE job_id >= 1000;`. Backfills: a compressed chunk rejects UPDATE/DELETE, so run any backfill (like `scripts/backfill_fill_pnl.sql`) on the affected tables before they age past 1 day, or decompress first: `SELECT decompress_chunk(c, if_compressed => true) FROM show_chunks('<table>') c;` (the policy recompresses later). Change the order_events retention with `SELECT alter_job(<job_id>, config => '{"keep_days": 14, "batch_rows": 50000}');` (size it against the rate above and the free disk, remembering that the 7 daily dumps live on the same disk). Run the job once now: `SELECT run_job(<job_id>);`. `fills.seq` (same migration) is the arrival order of fills; the bot restore and `scripts/backfill_fill_pnl.sql` order by it, so a re-run of the backfill after a restart gives the same P&L the live tracker stamped.

Order history of the strategies (OPS-03): `tm_events` and `tm_orders` grow by about 1.55 GB a day while `strategy-host` runs. Scripts that compress them without deleting a row, with stop times, checks and the way back, are in `scripts/ops/history/README.md`. **They are not applied** to the running database; they are run by hand, only after the owner's yes. Where they were applied, finished strategy orders older than 2 days are in `tm_orders_old`: read `tm_orders_all` (both tables). No tables with these names: not applied.

Restore (drilled 2026-11-23 into a throwaway container). Never restore over the live database; test into a scratch one:
1. `docker run -d --name mm-restore-test -e POSTGRES_USER=mm_bot -e POSTGRES_PASSWORD=<throwaway> -e POSTGRES_DB=mm_bot timescale/timescaledb:latest-pg16` (same image as compose, no volume, no published port); wait for `docker exec mm-restore-test pg_isready -U mm_bot`.
2. `docker cp ./mm.dump mm-restore-test:/tmp/mm.dump`. In Git Bash on Windows prefix the commands with `MSYS_NO_PATHCONV=1`, otherwise `/tmp/...` is rewritten to a Windows path.
3. `docker exec mm-restore-test psql -U mm_bot -d mm_bot -c "SELECT timescaledb_pre_restore();"`, then `docker exec mm-restore-test pg_restore -U mm_bot -d mm_bot --no-owner /tmp/mm.dump`, then `... -c "SELECT timescaledb_post_restore();"`. The `pg_dump` warning about circular foreign keys on `continuous_agg` is harmless with this sequence.
4. Compare row counts of `fills`, `order_events`, `pnl_snapshots`, `alerts`, `fills_archive`, `_sqlx_migrations` with the source (rows written after the dump will differ).
5. `docker rm -f mm-restore-test`.

To recover the real stack from a dump: stop the bots (`docker compose stop bot bot-btc`), restore into an empty `tsdb_data` volume with the same steps (pre_restore, pg_restore, post_restore), start the stack, then clear-kill if a kill row was restored. This last step is not drilled.

## 9. Common problems

| Symptom | Cause / fix |
|---|---|
| `docker compose up` says `set POSTGRES_PASSWORD in .env` (or another name) | Required variable empty; fill `.env` (section 1) |
| Bot container restarts, log says `JWT_SECRET is weak` / `CONTROL_PIN is weak` | Use real values, or for local paper dev only `MM_DEV_INSECURE=1` |
| A service is `unhealthy`, log says `database not ready; waiting` | `timescaledb` is down or still starting; the service continues by itself when it answers (section 14) |
| Login fails (401) right after setting the hash | The hash was not single-quoted in `.env`; `$` parts were eaten |
| Dashboard loads, API calls fail with 403 | Host or origin not in `dashboard.allowed_hosts` / `allowed_origins` |
| Changed `POSTGRES_PASSWORD`, bots cannot connect | Volume kept the old password; run the `ALTER USER` step (section 7) |
| Host `cargo test` fails with `Permission denied (os error 5)` | Kaspersky quarantines fresh test binaries; exclude `target\` or run tests in Docker (README "Develop") |
| Port already allocated | Another local project holds it; change `MM_TSDB_PORT` / `MM_REDIS_PORT` / `MM_DASHBOARD_PORT` in `.env` |
| A few `Stale market data` REJECTs in `order_events` (under 1 % of orders) | Known open issue R-09 (router sees a Place before the venue's first book); a missing quote, no exposure |

## 10. What the bot does while you are away

Does, by itself:
- Quotes bid and ask on three venues' paper books, requotes on market moves or after `quoting.max_quote_life_ms`, pulls quotes for a venue whose data is stale (`market_data.stale_threshold_ms`, measured on local receive time) and quotes again when the data returns.
- Enforces pre-trade limits on every order: position (`risk.max_position_pct` of `risk.capital_usd`, counting resting orders, reduce-only when over), price collar (`risk.price_collar_bps`), post-only never crossing the touch, no new orders while killed. Cancels are never blocked.
- Halts itself on daily loss, max drawdown, all venues down, clock drift, and persists the halt; cancels all paper orders, then waits for a human.
- Restarts with Docker (`restart: unless-stopped`), restores state, and stays halted if it was halted.
- Reconnects market-data feeds with exponential backoff.

Does not:
- Notify you. There is no Telegram, email or other outbound alert channel; alerts live in the dashboard, the `alerts` table and the logs. A halt can sit unnoticed. For unattended use, add an external alert before relying on it (not built).
- Clear a kill, raise a limit or change config. Only a human does, with the PIN.
- Trade live, hold keys, or contact any exchange except to read public market data.
- Watch itself from outside: if the host or Docker stops, nothing reports it. There is no heartbeat monitor.

Who to call: you (the owner). There is no on-call and no second operator.

Incident template (copy into `docs/` when something happens): time (UTC) and symbol; halt reason from `/api/health`; `kill_state` row and the last 100 log lines of the bot (`docker compose logs --tail 100 bot`); fills and `order_events` counts around the time; whether the cause is understood; what was cleared and when; follow-up.

## 11. Paper limits (read before trusting any number)

- **No queue position.** The paper venue fills a resting order as soon as one real trade prints through its price, as if it were first in the queue, with no market impact. Fill rate, spread capture and P&L are optimistic by an unmeasured amount. They are not evidence of a profitable strategy and not a basis for sizing real money.
- No testnet run, no live venue call of any kind has been made. Live order code exists behind the `live` feature but was never exercised against a venue. Unknown outcomes (timeouts, 5xx), rate limits (429/418), signed requests and venue-side cancel-on-disconnect are untested.
- No stage-1 soak: only a 16 min 52 s paper soak plus about a day of history. The 14-day paper stage, the backtest-live parity report (G11) and every live rollout gate are open. Live needs the owner's explicit yes per stage.
- No external alerting, no outside heartbeat (section 10).
- Dev credentials may still be active on the owner's machine (admin / PIN 000000 / `MM_DEV_INSECURE=1`): rotate, then remove the flag (review item R-37).

## 12. API routes (bot REST + WebSocket, ports 8080 / 8081)

10 routes, from `crates/dashboard_api/src/lib.rs` `router()`. Every route is behind the Host/Origin guard (403 for a foreign Host or Origin). "JWT" = `Authorization: Bearer <token>` from `/api/login`. The bot does **not** serve `/llms.txt` today (see the gap note in the CHANGELOG known issues). The paper terminal serves the same `POST /api/login` on port 8086 (section 17).

| Method | Path | Auth | Purpose |
|---|---|---|---|
| POST | `/api/login` | none | Body `{"password":"..."}` -> `{"token","expires_at"}`; 401 on a wrong password |
| GET | `/api/health` | none | Liveness: `status`, `mode` (Running/Paused/Killed), `halted`, `halt_reason`, `halted_at`, `paper_mode`, `timestamp` |
| POST | `/api/control/{action}` | JWT + PIN in body `{"pin":"..."}` | `pause`, `unpause` (alias `resume`), `kill`, `clear-kill` (alias `clear_kill`); other actions 404 |
| GET | `/api/history/signals` | JWT | Downsampled signals; query `hours`, `max_points` (10..5000, default 2000) |
| GET | `/api/history/fills` | JWT | Persisted fills; query `hours`, `max_points` |
| GET | `/api/history/fills/today` | JWT | Today's (UTC) fill count and wins, uncapped |
| GET | `/api/history/alerts` | JWT | Persisted alerts; query `hours` |
| GET | `/api/history/pnl` | JWT | P&L curve from `pnl_snapshots`; query `hours`, `max_points` |
| GET | `/api/config` | JWT | `config.yaml` as text plus a `derived:` block (capital-relative limits in USD and base units) |
| GET | `/ws?token=<jwt>` | JWT in query | msgpack stream (orderbook, trades, signals, regime, quotes, fills, position, pnl, alerts, health) |

## 13. Dry-run record (read-only, 2026-11-23, running stack)

Walked on the running paper stack without killing or restarting anything:

| Step | Command | Result |
|---|---|---|
| Compose valid | `docker compose config -q` | exit 0 |
| Services | `docker compose ps` | 7 services Up, `timescaledb` healthy, every port `127.0.0.1:...` |
| Health ETH / BTC | `curl -s localhost:8080/api/health` / `:8081` | `"status":"ok","mode":"Running","halted":false,"paper_mode":true` for both |
| Dashboard | `curl -s -o /dev/null -w %{http_code} localhost:3300` | 200 |
| Auth guard | `/api/config` without token; `Host: evil.example` | 401; 403 |
| Halt state in DB | `SELECT ... FROM kill_state` | 0 rows (nothing halted) |
| Baselines in DB | `SELECT ... FROM risk_state` | 2 rows (ETH, BTC), capital 10000 |
| Fills / order log | fills per symbol; `order_events` last 5 min | BTC 4205 / ETH 8367 fills; `CREATED` = `ACK` + `REJECT` exactly for both symbols (ETH 1726 = 1722 + 4, BTC 1292 = 1291 + 1) |
| Alerts | `SELECT ... FROM alerts ORDER BY ts DESC` | rows present (regime changes, stale-data warnings) |
| Kill, pause, clear-kill, restart, password rotation | not run here | state-changing; run on paper on 2026-11-22 in the QA drills (QA drill: kill, restart still halted, wrong PIN refused, clear-kill, trades again; BTC restart restores state) |

## 14. Health checks and the watchdog (S2-O07, OPS-01, OPS-04)

Two layers notice a dead bot or a service without storage. A killed or halted bot still answers `/api/health` with 200 (healthy by design; the halt shows in the JSON).

**No service records without its database (OPS-01).** `bot`, `bot-btc`, `platform`, `terminal`, `screener`, `arb-bot` and `pm-bot` wait for the database at startup for as long as it takes (one attempt every ~4 s, one ERROR log line a minute) and start by themselves when it answers. While they wait, and whenever a running service loses its database, `/api/health` answers **503** with `"storage":"missing"`. A run without a database needs the explicit setting `MM_NO_DATABASE=1` (tests, local runs; compose does not pass it on): `"storage":"disabled"`, nothing is stored, the bot stays halted. For the bots the wait includes loading their fills (OPS-02): if that query fails they retry and never start from zero position; the ERROR line names the cause (`loading the fills: ...`).

**Only a rebuilt image waits (OPS-08, 2026-12-22).** Compose builds one image per service (`marketmaking-bot`, `marketmaking-bot-btc`, ...); `docker compose build bot` does not touch `bot-btc`. A container on a pre-OPS-01 image (built before 2026-12-14) gives up after 4 connect attempts, logs `TimescaleDB unreachable - running WITHOUT persistence` and then stores nothing (no `md_book`, `md_trades`, fills, `pnl_snapshots`) while `/api/health` stays 200. That is how `bot-btc` lost BTC/USDT from 2026-12-16 09:34Z: after a host outage Docker restarted it before the database accepted connections, and it was never rebuilt. After rebuilding one bot, rebuild its sibling too. Check: `docker image ls --format '{{.Repository}} {{.CreatedAt}}' | grep marketmaking-` and the start-up log, which must show `market-data recorder started` and, minute by minute, `recorder last minute`. Writers are `bot` / `bot-btc` for `md_*` (symbol = `MM_SYMBOL`) and `platform` for `pf_*`: a `platform` restart does not bring `md_book` back.

**Image age (OPS-09).** `powershell -NoProfile -ExecutionPolicy Bypass -File scripts\ops\image-age.ps1` (read only) flags an image or container older than its sources or its siblings; `-Brief` shows only those.

**Kill switch.** Nothing is quoted while the bot waits. A stored kill always wins. With no stored kill, a database that was unreachable (or fills that could not be loaded) for more than 10 s at start still means halted (`kill store or fills were unreachable at start`); this halt is stored like any other and needs clear-kill with the PIN. Data is recorded meanwhile.

The list above does not include `strategy-host`: it needs the database to start, and once running it goes on without it in a reduced state (section 15.7).

| Layer | What | Where |
|---|---|---|
| Docker `healthcheck` | `bot`, `bot-btc`: bash `/dev/tcp` GET `/api/health` must return 200 (the image has no curl/wget; `Host: localhost:8080` is on `allowed_hosts`). `dashboard`: busybox `wget` of `/` (the dashboard has no `/api/health` route). Interval 15 s, 3 retries. `restart: unless-stopped` stays: Docker restarts a crashed container, a hung-but-running one is shown `unhealthy` (Docker does not restart it; the watchdog alerts instead). | `docker compose ps` shows `(healthy)` |
| `watchdog` service | `scripts/watchdog.sh`, every 15 s from inside the compose network: the database answers; `/api/health` of both bots, `pm-bot`, `arb-bot`, `screener`, `platform`, `terminal`, `strategy-host` is 200; each of them, and `record-mexc` (`mdx_book`, `mdx_trades`), still stores rows; the two file recorders still write data files (see below). Not answering for >= 180 s, or no row younger than 5 min (seen for 60 s) -> ONE `CRITICAL` row (`kind=System`) per outage in `alerts`; when it is over -> ONE `INFO` row. The screener stores one row per 600 s window, so its limit is 1500 s. Rows are written under both bot symbols, because the dashboard shows alerts of the bot it talks to (a dead bot cannot show its own outage). | `docker compose logs watchdog` |

Check it:

```bash
docker compose ps                      # bot, bot-btc, dashboard (healthy)
docker compose stop bot-btc            # wait > 3 min
docker compose exec -T timescaledb psql -U mm_bot -d mm_bot -c \
  "select ts,severity,symbol,message from alerts where message like 'Watchdog%' order by ts desc"
docker compose start bot-btc           # INFO recovery row follows within ~15 s
```

**`strategy-host` and `terminal` (OPS-04)** can be fine without new orders or fills, so their row checks have their own rules; the alert comes after 5 min without the expected write, seen for another 180 s.

| Alert | Means | Does not alert |
|---|---|---|
| `strategy-host: no new row in st_snapshots` | An instance that ran stopped storing. The host saves the state of every running instance each 10 s, also while it is locked, killed or has no signal. Find it: `select instance, ts from st_snapshots order by ts` | An instance without a task: stopped by the owner; locked, killed or blocked when the host started; waiting for its venue; its file removed. The reason is on the page `/strategies`. So an instance that did not come back after a restart is not reported either |
| `terminal: no new row in tm_positions` | The terminal no longer saves its positions (every minute, flat ones too), or today's row in `tm_risk_days` is missing | No trades, a daily lock, an account that never traded |

**Recorders (OPS-10).** `record-mexc` is checked by rows: `record-mexc-book` and `record-mexc-trades` (5 min, seen for 60 s). `mm-record-perps` and `mm-record-recorder-1` (containers of their own compose projects, no database, no health endpoint) are checked by files: their data folders are mounted read only into `watchdog`, and an alert comes when no `*.zst` file in the folders of today and yesterday (UTC) was written for 5 min (seen for 60 s). `meta-*.jsonl` does not count: it is written while nothing is received too. The check is per recorder, not per symbol or stream: one silent symbol beside live ones is not reported. A recorder stopped by its disk limit writes nothing and is reported. Folders, if they move: `MM_RECORD_PERPS_DATA` (default `D:/mm-record-perps/data`), `MM_RECORD_SPOT_DATA` (default `./research/latency/record/data`); check list: `MM_WATCHDOG_FILES` (`name|dir-in-container|max-age-s`).

**Stopped on purpose.** `MM_WATCHDOG_STOPPED` (`.env`, default empty; spaces or commas) lists services that must not alert, for example `bot bot-btc`: their health and their rows (`md_book`, `pnl_snapshots`) go stale by design. Names: a compose service (`bot`, `bot-btc`, `record-mexc`, `screener`, ...), `mm-record-perps`, `mm-record-recorder-1`, or one check (`eth-book`). Remove a name when the service is started again, or its next outage stays silent. After a change: `docker compose up -d --no-deps watchdog`. An outage that was open for a listed service gets no `INFO` row.

Tunables (`.env`, optional): `MM_WATCHDOG_THRESHOLD_S` (180), `MM_WATCHDOG_INTERVAL_S` (15), `MM_WATCHDOG_NOTIFY_CMD`, `MM_WATCHDOG_STOPPED` and the recorder folders above. Health targets are `WATCHDOG_TARGETS` (`name|base-url|Host-header|symbol`), row checks `WATCHDOG_ROWS` (`name|table|symbol|max-age-s`), both in `scripts/watchdog.sh` (`-` = no symbol); add a new service there. Test: `sh scripts/tests/watchdog_test.sh` (Linux shell, no network or database); the rules of `strategy-host` and `terminal`: `scripts/tests/watchdog_sql_test.sh` (scratch Postgres container, command in its header).

Notifier hook (Telegram later, F-01): set `MM_WATCHDOG_NOTIFY_CMD` to a script mounted into the `watchdog` service. It is called as `<cmd> <SEVERITY> <name> <message>` before the DB write; the default is log-only. Put the bot token in `.env` and read it inside that script; the watchdog itself never handles tokens.

Limits: outage state is in memory (`/tmp`), so restarting the watchdog during an outage restarts the 3-minute count and may alert once more. If the DB itself is down, the notifier runs at once and the `CRITICAL` row is written when the DB is back. A dead host also kills the watchdog; an off-host heartbeat (healthchecks-style URL) is the remaining part of O-07 and needs the owner's choice of service.

## 15. Strategy host (port 8087)

Paper strategy instances (`strategy-host`, binary `strategy_host`). Limits over all of them are in `config/strategies.yaml`, one instance per file in `config/strategies/`. Plugins registered in the code: `probe`, `mm`, `grid`, `cvd_div`, `pairs`, `mm_pro`, `fbo`, `brk`, `absorb`. Instances configured today: `probe-a`, `probe-b`, `mm-btc`, `mm-btc-fast`, `mm-eth`, `mm-eth-fast`, `grid-sol`, `cvd-btc`, `pairs-eth-btc` (`mm_pro`, `fbo`, `brk` and `absorb` have no instance file). The 24 h exit run of the host (F3-V04) did not reach 24 h in one piece: the longest piece was 19.42 h, and the owner accepted 56.6 h in sum over nine starts on 2027-01-01 (details in `docs/ARCHITECTURE.md` section 13.3). Nothing here has been observed for longer than that in one process.

### 15.1 Start and stop

| Action | Command | Effect |
|---|---|---|
| Start | `docker compose up -d --build strategy-host` | Needs a healthy `timescaledb`, `JWT_SECRET` and `CONTROL_PIN` in `.env`. Healthy when `GET http://127.0.0.1:8087/api/health` answers 200 (compose healthcheck, start period 60 s) |
| State of the instances | `GET /api/st/instances` on port 8087 with the login token | State, reason of a lock or block, position, equity |
| Logs | `docker compose logs --tail 100 strategy-host` | |
| Apply a config change | `docker compose restart strategy-host` | `./config` is mounted read-only, so no rebuild. Positions, orders, strategy state and statistics are restored (section 15.4) |
| Rebuild after a code change | `docker compose up -d --build --no-deps strategy-host` | Never rebuilds `platform`, `bot` or `bot-btc` |
| Stop the host | `docker compose stop strategy-host` | SIGTERM: every instance gets a stop, its resting orders are cancelled (8 s allowed). **Not a kill**: no kill row, positions stay stored and the next start restores them |
| Stop one instance | `POST /api/st/instances/{id}/stop` (login token, no PIN) | Ends its task, keeps the position (unvalued until the next start). Refused with `closing` while a kill is still closing the position |
| Start one instance | `POST /api/st/instances/{id}/start {"pin":"..."}` | Records the wish of the owner. There is no start inside the running process: the instance trades after the next `docker compose restart strategy-host`. Refused with `killed` or `not_paper` |

One host per database: it takes the Postgres advisory lock `"mm-strat"` at the start and tries for 10 s. A second `strategy_host` on the same database exits with `another strategy_host is running on this database`. If the connection that holds the lock is lost (database restart) the host does **not** end: it writes nothing and refuses new orders until it holds the lock again (section 15.7).

The host refuses to start in any mode other than `execution.mode: paper`. It has no exchange key and no venue order call. A bad instance file blocks that instance only (reason in the API state and the log); the other instances run.

A **new instance file** in `config/strategies/` becomes a running paper instance at its first registration, that is at the next start of the host. Check it with `GET /api/st/instances` before leaving it alone.

### 15.2 The kill paths

"Killed" = the instance cancels its opening orders and, by its `on_kill`, closes the position at market (`flatten`, default) or holds it (`hold`). The kill is stored in `st_instances` / `st_host`, survives restarts, and is told once per episode in `st_events` and the `alerts` table (CRITICAL, plus the optional `ST_NOTIFY_CMD <SEVERITY> <name> <message>` hook). The kill state in memory decides; the database never delays a kill. While the host is without its database, a kill still cancels at once but its closing orders wait (section 15.7).

| # | Path | Scope | Needs | Reason shown |
|---|---|---|---|---|
| 1 | Kill file: `echo reason > config/KILL` in the repository root | All instances, within a second | Neither API nor database | `host kill switch: kill file: <first line>` |
| 2 | `POST /api/st/kill_all {"reason":"..."}` (login token) | All instances | The API | `host kill switch: <reason>` |
| 3 | `POST /api/st/instances/{id}/kill {"reason":"..."}` (login token) | One instance | The API | `kill switch: <reason>` |
| 4 | Drawdown of an instance: `limits.max_drawdown_pct` of peak equity | That instance | Nothing | text with `drawdown` |
| 5 | Panic of a strategy (it panicked, or an event loop passed 1000 events in a step): the instance is stopped and killed | That instance | Nothing | the panic text, alert kind `System` |
| 6 | Position does not equal the stored fills at the start (section 15.4) | That instance | Nothing | `position of <id> is <stored>, its fills say <fills>` |
| 7 | Daily loss over all instances: `risk.daily_loss_pct` (0.03) of the summed day-start equity | All instances, a **lock**, not a stored kill | Nothing | lock until next 00:00 UTC |
| 8 | Daily loss of one instance: `limits.daily_loss_pct` | That instance, a lock | Nothing | locked until 00:00 UTC |

Kill and stop do not need the PIN, on purpose: a halt is always safe to ask for. Only clearing and starting need it. Last resort when nothing else answers: `docker compose stop strategy-host` (a stop, not a stored kill).

Not kills but related: `host_gross` refusals (positions plus resting orders of all instances would pass `risk.max_gross_usd`), the health gate (a venue clock further than `health.max_clock_offset_ms` = 30 000 ms off, or an instrument that does not trade, lets only reducing orders pass) and the `late` alarm below.

### 15.3 Clearing a kill

Only the owner clears a kill, with the PIN. Nothing clears it by itself, except the daily-loss lock at UTC midnight.

1. Find the cause first: `GET /api/st/instances/{id}` (`reason`), `st_events` (`kind = 'kill'`), the log.
2. If the kill came from the file: `rm config/KILL`. Removing the file alone does **not** clear the kill; it only allows step 3 (`clear_kill_all` answers `409 kill_file` while the file exists).
3. Clear:
   ```bash
   curl -s localhost:8087/api/st/instances/<id>/clear_kill -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d '{"pin":"<PIN>"}'
   curl -s localhost:8087/api/st/clear_kill_all           -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d '{"pin":"<PIN>"}'
   ```
   `clear_kill_all` ends the global kill only; kills of single instances and the loss lock stay. `$TOKEN` is the token of `POST localhost:8080/api/login` (same secret). Wrong PINs: 5 per minute over the whole process, then `429 pin_throttled`.
4. An instance that was not running when it was killed trades again only after `docker compose restart strategy-host`.

An instance killed with `flatten` is flat once cleared; with `hold` it still holds its position, and its strategy decides again after the restart.

### 15.4 Restart, restore and reconcile mismatch

At every start each instance goes through `restore::begin` before it may trade:

1. **Warmup** over recorded history (`warmup_mins` of the instance, from `pf_*`), on an account of its own: orders muted, no fills, no funding, the risk day untouched.
2. **Compare** the stored account (`tm_positions`, `tm_risk_days`) with the sum of its stored fills (`tm_fills`): position quantity, fees and realized P&L, tolerance 0.000001 quote units, a rounding of the average entry is no mismatch. Open orders are compared with their fills as well.
3. Load the last strategy snapshot (`st_snapshots`), take a new generation (`st_instances.generation`, part of every client order id), close the orders that did not survive. Resting orders survive only a break shorter than `stale_ms`; an order that was never acknowledged is closed and not sent again.
4. Orders in the write-ahead journal (if `journal:` is set in `config/strategies.yaml`) are stored first; a stored row with another request than the journal line stops the start.

**Mismatch.** If step 2 finds a difference the instance is **killed** (one alert, reason `position of <id> is <stored>, its fills say <fills>`, or `fees of ...` / `realized of ...`) and **nothing is repaired**. The other instances run. What to do:

1. Read the reason in `GET /api/st/instances/{id}` and `st_events`; compare `tm_positions` and `tm_fills` of the account `st:<id>` (read only).
2. Find the cause (a manual edit of a `tm_*` row, a restore of an old database, a crash between a write and its row) before touching anything.
3. Do not clear the kill to "see what happens": the position is then traded on from a wrong base. Fix the data on purpose (a decision of the owner, with a backup), or retire the instance (`POST .../lifecycle {"pin":"..","lifecycle":"retired"}` after a stop) and start a new id.
4. Only then clear the kill (section 15.3) and restart the host.

Other things the start refuses (the instance is blocked, the others run, the reason is in the API state): lifecycle not `paper`, stopped by the owner, daily lock, a venue that does not answer (tried again every 30 s, the others run meanwhile), an instrument the venue no longer lists, a venue clock offset beyond `health.max_clock_offset_ms`.

### 15.5 States after a kill, blocks and alarms

**After a kill.** `on_kill` of the instance decides: `flatten` (default) closes the position at market, `hold` keeps it. The kill is stored and survives restarts. Removing `config/KILL` does not clear it. Only the owner clears a kill, with the PIN: `POST /api/st/instances/{id}/clear_kill`, or `POST /api/st/clear_kill_all` for the kill of all instances (remove `config/KILL` first). An instance that was not running when it was killed trades again only after a restart of the host.

**Killed with an open position, then restarted.** A killed instance that still holds a position starts all the same, but only to close it, if it is a running paper instance (not stopped by the owner, not retired). Its strategy is never called, there is no warmup, every stored order is closed first and the size comes from the stored fills, so a second restart in the middle cannot close twice. API states:

| `state` | Meaning |
|---|---|
| `closing` | `flatten`: waits for a fresh book and a trading instrument, then closes at market. `reason` says what it waits for |
| `stuck` | Every position left is in an instrument that does not trade (halted, delisted, prelaunch). Nothing is tried until it trades again; one `position_left` alert. A stop is allowed and leaves the position as it is |
| `stopped` | Flat, and still killed; or `hold`: the position is only valued; or the kill was cleared meanwhile: the position stays until the next start of the host |

Once flat it stays killed: nothing in this path clears a kill. The position counts in the gross limit of the host. Ways out of `hold`: set `on_kill: flatten` in the file of the instance and restart the host (it closes, then stays killed), or clear the kill and restart (it trades again with the position, and its strategy decides).

**A kill cannot close a position in a delisted or prelaunch instrument.** The paper engine rejects every order there, reduce-only ones too. The instance says so in `reason` (`stuck`, or `running` with a reason) and raises one `position_left` alert per instrument and run. The position stays at its last price until the venue trades it again or somebody books it out by hand. An instrument the venue no longer lists at all blocks the instance at the start; the alert and the reason say so.

**Blocked with a position.** An instance that does not start for another reason (daily lock, stopped by the owner, not paper, its position does not equal its fills) does not trade. The API shows it with its last known position and equity, its exposure counts in the gross limit of the host (where position and fills differ, the larger one), and one `position_left` alert is raised per start of the host, unless that start has just killed it with an alert of its own.

**`late` alarm.** Market data whose venue time is more than `stale_ms` (5 s) behind our clock, or ahead of it, is dropped at once; a book next to a late print is dropped too. The alarm (WARNING) waits until the lateness has lasted `stale_ms` by the venue times of the late events, with no event of the same kind in time in between, and comes once per episode (an episode ends after a minute without late data). A single old print, as Coinbase sends several a day, is dropped without an alarm. With the alarm: the socket has fallen behind (2026-12-14: all data 34 s late for hours); the instrument goes stale and its orders are cancelled until data is in time again. A restart of `strategy-host` opens new sockets.

**Refused orders.** Most refusals leave no order row (`host_gross`, `killed`, `halted`, `clock`, `not_ready`, `warmup`, `stopped`). Counts by code are in `report.refused_by` of `GET /api/st/instances/{id}` and in `detail` of `st_equity`, since F3-33; before that only in `st_snapshots.data->'stats'->'refused'`. `host_gross`: positions plus resting orders of all instances would pass `risk.max_gross_usd`, so only orders that reduce pass. It is set to 1000000 in `config/strategies.yaml`, far above what the position caps of the instances add up to, so that paper instances can be tested side by side; each instance keeps its own position cap.

**Daily loss lock.** The loss limit over all instances ends by itself at the next UTC midnight.

**An instance is blocked at the start.** The other instances run. The reason is in the API state and in the log. If the stored position does not equal the stored fills, the instance is killed and nothing is repaired: find the cause first.

**Watched** by the `watchdog` service since OPS-04, see section 14.

### 15.6 Adding a plugin in five steps

A plugin is a compiled-in Rust module: a synchronous, deterministic event handler (BLUEPRINT ADR-P2). It has no I/O, no wall clock, no randomness and no hash-map iteration; time comes from `ctx.now()`. A test scans `crates/bot_core/src/platform/strategies/` for `Utc::now`, `Instant::now`, `SystemTime`, `HashMap`, `HashSet`, `std::fs`, `tokio::` and more, and fails the build.

1. **Write the module** `crates/bot_core/src/platform/strategies/<name>.rs` (copy `probe.rs`, the smallest). It needs `pub fn meta() -> StrategyMeta` (name, `Category`, `version`, parameter specs with defaults and limits) and `pub fn build(&InstanceCfg, &Params) -> Result<Box<dyn Strategy>, FieldError>`; the struct implements `Strategy`: `meta`, `subscriptions`, `on_start`, `on_event`, `on_stop`, `snapshot`, `restore`. Orders go through `ctx.submit(NewOrder{..})` and only that; every one passes the risk gate. `restore` must drop order ids that are not in `ctx.open_orders()` and take the position from `ctx`, not from the snapshot.
2. **Register it**: `pub mod <name>;` in `strategies/mod.rs`, and one `Entry { meta: <name>::meta, build: <name>::build }` in `strategies/registry.rs`; raise the array length of `ALL` and add the name to the set in the registry test. Bump `version` in `meta()` on any later change of behaviour.
3. **Test it** with the helpers of `runtime/testkit.rs` (scripted inputs, `InstanceCore`): decisions on a fixed input list, refusal of bad parameters, snapshot round trip (`snapshot` then `restore` gives the same decisions), and the purity scan above. Run `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`.
4. **Replay it** on recorded days before anything runs live: `replay --instance config/strategies/<id>.yaml --from <t> --to <t> --out <dir>` (reads `pf_*` read-only, `--warmup-mins N` optional; `--source md` replays what the old `bot` recorded) gives `fills.csv`, `decisions.log`, `equity.csv`, `markouts.csv` and `summary.json`; the same run twice must give equal digests. Fix the parameters **before** the first replay and count every parameter set tried (see the rules in `research/f3_plugins/REPORT.md`).
5. **Configure and start it**: one file `config/strategies/<id>.yaml` (`id` is `[a-z0-9-]`, 1..=32 chars; `strategy: <name>`; `params`; `instruments: ["venue:SYMBOL:kind"]`; `deposit`; `fee_tier` and `latency` per venue, tiers from `config/fees/<venue>.yaml`; `limits`; `on_kill`; `stale_ms`; `warmup_mins`). Then `docker compose up -d --build --no-deps strategy-host`. The instance registers as a running paper instance at that start. Confirm with `GET /api/st/strategies` (the plugin and its parameter schema) and `GET /api/st/instances` (the instance), and watch `docker compose logs strategy-host` for the first minutes. To put its inputs into a capture for the live == replay proof, add its id to `capture.instances` in `config/strategies.yaml`.

Nothing in these steps touches `platform`, `bot` or `bot-btc`; the plugin needs no key and has no live path.

### 15.7 The host without its database

The database must be reachable when the host **starts**: otherwise the start fails and compose tries again. A host that is already running does not end when it loses the database.

**How it looks.**
- `curl -s localhost:8087/api/health` answers **503** with `"status":"unhealthy"` and `"storage":"missing"`; `docker compose ps` shows `strategy-host` as `unhealthy` (Docker does not restart a container for that).
- Log (`docker compose logs strategy-host`): ERROR `the host lock is lost: nothing is written and new orders are refused until it is held again`, then at most about once a minute `the host lock is not held yet`.
- The watchdog raises its alert for `strategy-host` after its usual delay (section 14); if the database itself is down, the row in `alerts` is written when it is back.

**What goes on.** Market data, fills of resting paper orders, the stale-data watchdog, cancels, and every kill path: the kill file, the API (`kill`, `kill_all`), drawdown and panic.

**What waits or is refused.**
- Every new order is refused, also one that reduces a position.
- A kill therefore cancels at once but **closes the position only after the database is back**: the closing order is tried again (after 1 s, slowing to once in 10 s). Until then the position stays open.
- Results (fills, order status) wait and are stored afterwards. If the host stops first, the next start stores what the journal holds (`journal:` in `config/strategies.yaml`). The journal is written without `fsync`: a power loss or a hard stop of the Docker VM can lose the last lines.
- History pages, start and lifecycle changes answer an error. A stop still stops the instance but answers an error, because the wish is not stored: send it again when the database is back.

**Coming back.** Bring the database back (`docker compose up -d timescaledb`). The host tries every second to take the lock and logs `the host lock is held again and no other host ran in between: results are stored again`. Nothing else is needed.

**When the host ends instead.** It ends without writing anything more, and compose restarts it, if another `strategy_host` holds the lock, another one started in the meantime, or an instance generation in the database is not the one this process gave it. The log says `the host lock cannot be taken again: this host ends and writes nothing`. Check that only one host runs on this database.

## 16. Research lab: add a hypothesis in five steps

Lab code is `research/lab` (see its `DATA.md` and `hypotheses/README.md`); the board is `/lab` in the dashboard. Setup once: `python -m venv .venv-lab`, `pip install -r research/lab/requirements.txt`, then run from `research/` (`PYTHONPATH=research`, `python -m lab <cmd>`). The lab reads the recorder database read-only and writes only `lab_*` tables. Paper only; nothing here touches a running container.

1. **Write the file** `research/lab/hypotheses/H<nn>.yaml`: `id`, `version`, `family`, `statement` (first line = title; claim, numbers, null), `data_spec`, `grid` (full product of the axes, at most 12 sets), `objective`, `horizon`, `exposure`, `kill`, `prior_look`, and `kind: event` (Python engine, rules block) or `kind: plugin` (Rust plugin through `replay`). Every fixed number carries `src` or `assumed: true` with `why`. For an event kind also write the setup module `lab/setups/h<nn>.py`.
2. **Register it**: `python -m lab new research/lab/hypotheses/H<nn>.yaml`. Check with `python -m lab list`. Registration must come before any run; the first `lab_runs` row freezes the spec. A change afterwards is a new file with `version: N + 1`, and its sets count as new trials of the family.
3. **Run it** over recorded days: `python -m lab run H<nn> --from <UTC time> --to <UTC time>` (one run per UTC day; `--dry-run` first, `--params '<json>'` for one set). Every run is logged, failed ones too, and all of them count as trials. With `LAB_DSN` set (scratch database) runs are aux: trials, never evidence.
4. **Evaluate**: `python -m lab eval H<nn>` (`--dry-run` prints without writing). Event kind needs the parity record of this id@version in `research/lab/parity/result.json` (else the verdict stays `pending` at best `no evidence`).
5. **Read the board**: `python -m lab board`, or `/lab` and `/lab/H<nn>` in the dashboard (`GET /api/lab/*`). Verdict is `evidence` only if retail CI > 0, DSR >= 0.95, PBO <= 0.2, q <= 0.10, >= 30 OOS trades and parity / repricing hold; `negative` if the CI is below 0; else `no evidence`. Rules: `docs/platform/knowledge/validation.md`.

Do not edit a registered spec, delete `lab_runs`, or point `eval` at scratch results.

## 17. Manual paper terminal (port 8086)

The owner's paper account on Binance USD-M (`terminal` service, page `/terminal` of the dashboard, settings in `config/terminal.yaml`). It has no exchange key and sends nothing to a venue.

| Action | Command |
|---|---|
| Start or rebuild | `docker compose up -d --build --no-deps terminal` |
| Logs | `docker compose logs --tail 100 terminal` |
| Health | `curl -s localhost:8086/api/health` |

Trading needs the login and then the PIN (`POST /api/tm/unlock`), which gives a trade token for `trade_token_hours` (4). `POST /api/tm/lock` ends every token issued so far.

**Login while the bot is stopped.** The terminal serves the same login as the bot, with the same password (`AUTH_PASSWORD_HASH`) and the same token. The page asks the bot of the selected pair first and the terminal only when the bot gives no answer at all; any answer of the bot is final. The pages that show the bot's data say that it does not answer.

| Method | Path (port 8086) | Auth | Answer |
|---|---|---|---|
| POST | `/api/login` | none, behind the Host / Origin guard | Body `{"password":"..."}` -> `{"token","expires_at"}` (1 h). 401 wrong password. 429 after 5 wrong ones in a minute (its own counter, not the PIN's). 503 when `AUTH_PASSWORD_HASH` is missing or is not an argon2 hash: nobody gets in |

The limit is one for all callers, so wrong guesses of one also lock out the others for that minute. The bot's own login has no limit. After a change of the password run `docker compose up -d --no-deps terminal`.

### 17.1 The protecting stop

- Unless `stop.required` is `false`, **every position has one stop**. An order may name its price; it becomes the stop of the whole position at the first fill that opens or adds to it.
- Without a named price, and with no stop yet, the default is used: 0.1 % for the symbols in `risk.majors` (BTCUSDT, ETHUSDT), 0.3 % for the others, measured from the average entry or from the price now, whichever is further from a loss, so it never fires at once. An existing stop stays.
- A stop on the wrong side, or one that would fire at once, refuses the order before it is sent (an order that only reduces is not refused; its stop is ignored).
- **Move it** on the page (the stop field of the position) or with `POST /api/tm/stop {"trade_token":"..","symbol":"..","price":".."}`. It **cannot be cancelled**: `this stop protects the open <symbol> position and cannot be cancelled: move it, or close the position`. "Cancel all" keeps it.
- The stop only reduces, always has the size of the position, ends with it, and the risk gate, the locks and the halt never refuse or delay it. Client order ids starting with `tmstop-` are reserved.
- **Restart.** The stop is stored with the account and comes back. A position found without a stored stop gets the default at the first price, with a warning.

The `stop:` section of `config/terminal.yaml` is commented out, so the defaults above apply. Uncomment it only after the terminal image is rebuilt: an older image refuses unknown keys and does not start.

### 17.2 Fill-or-kill and stop-limit

- **Fill-or-kill** (limit orders): filled in full at once or cancelled without any fill (`fok: not enough size within the price`). The size is counted from the book levels within the limit.
- **Stop-limit** (a trigger and a limit price): it waits for the last trade price to reach the trigger and then is a limit order: it takes what the price reaches and rests the remainder at the back of the queue. An order whose trigger is already passed when it arrives is rejected (`stop would trigger immediately`); one restored after a restart keeps waiting. A limit order can still be left unfilled after the trigger.

**Older images cannot read these orders.** An image from before the two types (TERM-03) does not start while an open fill-or-kill or stop-limit order is stored, and its order list fails while one is among the orders it reads. Do not roll the terminal back to such an image once one of these orders was stored.

### 17.3 Alerts

Add them in the "Alerts" widget, or with "+ Alert" on a chart and a click on the price. Delete them in the widget, or with the label "ALERT ✕" at the line on a chart. They need the login, not the PIN, and never send an order.

| Kind | Fires when |
|---|---|
| Price | the last trade reaches the price or jumps over it |
| Near level | the last trade comes within the given ticks or percent of the level, or jumps over it |
| Density | a big (or only a huge) density within the given percent of the price has stood for the given seconds. Step and thresholds are those of the ladder when the alert was added; densities that stood already do not count until they were gone |

- Each fires **once**. "Arm" makes it wait again, from the price now.
- They work with the page closed. What fired meanwhile shows in a banner when the page opens. There are **no messages outside the page** (no Telegram, no mail).
- **Restart.** Alerts come back. If the price is beyond the level at the first trade after the restart, the alert fires and says "while the terminal was down". **A level that was reached and left again in that time is not noticed.**
- At most **50** alerts, armed and fired together. An armed alert keeps its symbol watched and takes one of the `watch` places of `config/terminal.yaml`; without a free place a new alert is refused with the reason. "armed, no feed" in the list means that it cannot fire yet.
- A density alert sees the book as the terminal knows it (1000 levels a side at the start). With thresholds by volume it sees nothing in the first 5 minutes.
- If the database does not answer, a new alert is refused. One that has fired still shows, and the terminal tries to store it again every 10 s.

The table is `tm_alerts` (migration 034). The terminal creates it itself at its start. An older image ignores it.

### 17.4 Density screener

**Off by default.** To switch it on, uncomment `scan:` in `config/terminal.yaml` (`max_symbols`, 50 suggested, at most 100) **after** the terminal image is rebuilt, then restart the terminal. An older image does not start with this key. Then add the "Density screener" widget.

| State | Meaning |
|---|---|
| stands | the order was in the last book |
| eaten | trades took most of what went |
| pulled | it went mostly without trades |
| stale | no book for over 10 s, or the sockets are lost: the row is old, not current |
| no answer | the page gets nothing from the terminal: all rows are old |

- A row is an order of at least `min_ratio` times the median row and `min_usd` (it stays one down to half of both). The page filters further: by default 50 000 USD, within 1 %, standing 10 s.
- **It sees the nearest 20 levels** (0.007 % of the price on BTC, 0.013 % on ETH, a few tenths of a percent on most alts). The full book is used only for a symbol that is open in the terminal. An order that leaves the view is hidden, not called pulled.
- "Stands" counts from when the screener **first saw** the order. It may be much older. After a gap of over 10 s in the books the count starts again.
- Eaten and pulled rows stay 10 s, and exist only for an order that stood 10 s. Size is how much went.
- Measured for 50 symbols (public data, 30 s): about 14 % of one CPU core in a debug build, 180 KiB/s in, 3 MB of memory, 40 REST weight an hour.
