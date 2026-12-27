# OPS-03: compressed history of strategy orders and events

`tm_events` and `tm_orders` grow by about 1.55 GB a day while strategy-host runs. These scripts store the history about ten times smaller and
delete nothing. **Nothing here runs by itself**: no migration, no service and no job of the project starts these files. Each step is run by hand
on the live database, only after the owner's yes.

| File | Does | Services |
|---|---|---|
| `counts.sql` | rows and checksum per account, on either layout, read only | any |
| `events_up.sql` | step 1: `tm_events` becomes a hypertable (chunks of a day, compressed after a day, segmented by `account`) | strategy-host and terminal stopped |
| `events_drop_old.sql` | removes the old table that step 1 keeps, after comparing it with the new one | any |
| `orders_up.sql` | step 2: `tm_orders_old`, the view `tm_orders_all`, the hourly job `tm_move_orders` | none stops, but strategy-host must run a build with this change |
| `orders_down.sql` | way back of step 2 | none stops |
| `events_down.sql` | way back of step 1, with all rows written since | strategy-host and terminal stopped |

Two rules hold everywhere: no row is removed before its copy was compared with it (count and checksum), and every script is one
transaction per change, so an error or a crash leaves the state from before.

## Before

1. The owner's yes, separately for step 1 and step 2 (step 2 takes rows out of `tm_orders`). No long paper run in progress.
2. **strategy-host runs a build with this change before step 2.** An older build does not show moved orders and can store one of them again
   from the journal of an instance that stood still for more than 2 days. Step 1 works with older builds too.
3. Not between 03:00Z and 03:45Z: the daily dump reads the same tables and step 1 needs them alone. Take a dump right before it
   (`MSYS_NO_PATHCONV=1 docker compose exec -T backup sh /scripts/backup.sh`) and wait for `backup ok`.
4. Size and free space: step 1 writes `tm_events` a second time (6.2 M events: 2.2 GB more at the peak, plus up to `max_wal_size` of WAL).
   The disk file of Docker on D: grows by that much and **does not shrink afterwards**: the space is free for the database, not for Windows.
   The stop mark of D: (25 GB free) must still hold after adding it.

```bash
H=scripts/ops/history
db() { docker compose exec -T timescaledb sh -c 'psql -X -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB" "$@"' sh "$@"; }
db -c "SELECT pg_size_pretty(pg_total_relation_size('tm_events')), pg_size_pretty(pg_total_relation_size('tm_orders'))"
```

## Step 1: `tm_events` (a stop of some minutes)

```bash
running="$(docker compose ps --status running --services strategy-host terminal)"; echo "$running"   # start only these again
docker compose stop -t 30 strategy-host terminal
db -At < $H/counts.sql > before.txt
db < $H/events_up.sql
db -At < $H/counts.sql > after.txt; diff before.txt after.txt && echo equal
[ -z "$running" ] || docker compose start $running   # never without a name: that starts every service, the bots too
```

- Time, 6.2 M events on 2 CPUs: 2 min on a quiet machine, 3 min 24 s with builds and tests beside it, so 20 to 35 s per million events, and
  `counts.sql` about 20 s each time. Plan 5 minutes of stop for 6 M events, 10 for 12 M.
- `docker compose stop` of strategy-host is not a kill: resting orders are cancelled, positions stay. `start`, not `up`: nothing is rebuilt.
  A service that was stopped before (the terminal usually is) stays stopped: `start` names only what ran.
- The script refuses while strategy-host runs (its advisory lock) and when it ran before. The terminal has no such lock: stop it by hand.
- Compression starts by itself in the background (11 days: 68 s). Look at it with
  `SELECT count(*), count(*) FILTER (WHERE is_compressed) FROM timescaledb_information.chunks WHERE hypertable_name = 'tm_events'`.
- The old table stays as `tm_events_before_ops03`. When the services ran well for a day: `db < $H/events_drop_old.sql` (44 s, compares again first).
  Until then the space of step 1 is used twice.

## Step 2: `tm_orders_old` (no stop)

```bash
db < $H/orders_up.sql      # below 1 s; the first run of the job starts at once
```

- The first run moves everything finished more than 2 days ago: 2.6 M orders in about 6 minutes. During it the write-ahead p99 rose from 10 to 22 ms.
- Counts: `counts.sql` adds both tables up, but strategy-host goes on writing, so before and after are equal only while it is stopped. With it running,
  check that no order is in both tables: `SELECT count(*) FROM tm_orders JOIN tm_orders_old USING (account, client_id)` must be 0.
- The job: `SELECT * FROM timescaledb_information.job_stats WHERE job_id = (SELECT job_id FROM timescaledb_information.jobs WHERE proc_name = 'tm_move_orders')`.
  After a crash of the database it goes on by itself some minutes later.
- `tm_orders` keeps its size on disk; the freed space is used by new orders. New growth is what gets smaller.

## The way back

| From | Do | Measured (2.6 M orders, 6.2 M events) |
|---|---|---|
| step 2 | `db < $H/orders_down.sql` | 71 s, also while the mover works (it is cancelled) |
| step 1 | stop strategy-host and terminal, `events_drop_old.sql` if not done, `events_down.sql` | 44 s + 2 min 5 s |

Order: step 2 first, then step 1; the switch can be made again afterwards (tried). Both compare before they drop anything. The way back needs the uncompressed space again (peak 4.0 GB above the start
for these rows). `orders_down.sql` holds the lock of the mover for its whole time: do not start strategy-host meanwhile, the replay of its journal would
wait for it and give up. After it an older build of strategy-host may run again.

## Dumps

A dump with compressed chunks restores with the steps of `docs/RUNBOOK.md` section 8 (`timescaledb_pre_restore`, `pg_restore`, `timescaledb_post_restore`):
counts and checksums equal, chunks still compressed, the jobs there. 3.1 M orders and 6.2 M events give 249 MB in 70 s, against 241 MB in the old layout:
**dumps do not get smaller**, seven of them stay on E:.

## Measured latencies, p50 / p99 in ms

| | old layout | new layout |
|---|---|---|
| write-ahead of two orders | 3.95 / 8.19 | 3.83 / 9.07 |
| results of two orders | 6.57 / 18.10 | 7.03 / 18.84 |
| check of a repeated write (`stored`) | 0.14 / 0.57 * | 0.55 / 1.62 |
| newest history page | 0.80 / 1.97 * | 1.58 / 5.64 |
| page 2 days back | 0.83 / 9.86 * | 7.15 / 19.44 |
| page 6 to 11 days back | 4.72 / 15.98 * | 6.98 / 17.29 |

\* measured at another time under another load, so compare the size only.
