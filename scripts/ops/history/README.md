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
