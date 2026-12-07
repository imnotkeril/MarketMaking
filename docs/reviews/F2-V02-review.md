# F2-V02 review - correctness and quality

## Correctness and quality

Scope: `git diff 52ce57d..0b0be85` (F2-12 workspace / layouts / per-symbol settings, F2-13 position calculator + tool,
F2-14 day stats + lock screen + round trips, F2-15 journal). Read-only review; no product files changed, no containers
touched, no DB writes.

### Findings

R-01 | P1 (bug) | dashboard/lib/workspace.ts:207-219 + dashboard/components/terminal/TerminalPanels.tsx:399-401 | Remapping a hotkey to a key that an *earlier* action holds is silently undone, and the key keeps its old action. Capture clears the old holder to `""`, then `sanitizeHotkeys` treats `""` as missing (`v.length >= 1`), puts the old holder back on its default key, and the dedupe pass keeps the first action in `HOTKEY_ACTIONS` order. Reproduced in node: bind `sellAsk` to `a` gives `{buyBid: "a", sellAsk: ""}`, and `actionFor(map, "a") === "buyBid"`. The trader thinks `A` now sells at the ask, but it still **buys at the bid**, and sell-at-ask has no key at all. This is a wrong-direction order from a hotkey. (The opposite direction works only by luck of the order: bind `buyMkt` to `d` gives `close: ""`.) Fix: keep an explicit `""` (unbound) from storage instead of falling back to the default (accept `typeof v === "string" && v.length <= 12`, defaults only for missing keys). In the dedupe pass, let the most recently assigned action win, or have capture pass the map without re-sanitizing. Add a node test: "bind a later action to an earlier action's key".

R-02 | P2 (risk) | dashboard/components/terminal/TerminalPanels.tsx:391-397 + dashboard/app/terminal/page.tsx:28 | Hotkey capture accepts modifier-only and navigation keys. `Shift`, `CapsLock`, `Tab`, `Enter`, `ArrowUp` and `F5` are all bound as their lowercased `e.key` (it passes the 12-char cap; verified `actionFor(map, "Shift")` returns the bound action). `useHotkeys` filters ctrl/meta/alt but not shift. So a trader who presses Shift to start a Shift+X binding binds `Shift` itself, and every later shift-click on the ladder ("shift = stop") also fires that action, e.g. buy market. Fix: in capture, ignore `Shift`/`Control`/`Alt`/`Meta`/`CapsLock`/`Tab`/`Enter`/`F1-F12`. A whitelist of single printable chars plus `" "` is simplest, enforced in `sanitizeHotkeys` too.

R-03 | P2 (bug) | dashboard/components/terminal/LockScreen.tsx:21,30-34 | The lock-screen countdown stalls. `lock` is selected as `s.account?.lock`, a new object on every `tm_account` frame (msgpack decode, published at least every 1 s by `on_second` plus on every exec event, engine.rs:662/350). The effect depends on `[lock, killed]`, so the 1 s interval is torn down and re-created about every second and often never fires. "time left" freezes or skips seconds, worse during fills. This is the "time to unlock" AC of F2-14. Fix: depend on primitives, e.g. `const locked = !!lock || killed` and `lock?.until`, or run the 1 s timer unconditionally while mounted.

R-04 | P2 (risk) | crates/bot_core/src/platform/terminal/engine.rs:537-546 | `TmCommand::DayStats` awaits a DB read of up to 50 000 fills (7-day lookback) plus a rebuild inside `on_command`, i.e. on the engine's single `select!` loop (engine.rs:682-689). While it runs, the engine processes no order submits/cancels, market data (md_rx backs up) or the 1 s lock/day-roll tick. Each open terminal tab triggers it every 15 s and on every change of `fills.length` (DayStats.tsx:29-38). Fix: compute day stats outside the engine, like the journal does (a `JournalFn`-style handler on the pool in `TmApiDeps`), or spawn the query and reply from the task.

R-05 | P2 (risk) | crates/bot_core/src/platform/terminal/journal.rs:210-246 + store.rs:368-372 | The round-trip builder starts from an arbitrary cut: a window start (`LOOKBACK_DAYS = 7`, or `days + 7` for the journal) and `LIMIT 50_000` newest fills. Neither is guaranteed to be at a flat position. A position opened before the cut (held over 7 days, carried over a restart from `tm_positions`, or older than the 50k-fill cap on a 90-day journal for an active scalper) has its exit fill read as the opening of a new trip in the opposite direction. The result is a phantom open short/long that never closes. The real trip is missing from `day_stats`, so `closed net` no longer equals day P&L, and the journal shows a wrong open trip. Fix: seed `build` with the signed position and average at the cut, e.g. aggregate the fills before `from` per symbol in SQL. Or extend the lookback until each symbol is flat. At minimum, flag trips whose first fill reduces a position the builder does not know about. Add a test with an exit-only first fill.

R-06 | P2 (risk) | crates/bot_core/src/platform/terminal/journal.rs:296-305 | MAE/MFE window mixes clocks. Paper fills are stamped on the host clock (`Utc::now()` for commands, `ev.ts_local` in `Account::on_market`, account.rs:258/274), but the excursion query filters `pf_trades.ts`, the venue clock. migration 021:6 documents that the host clock drifts seconds behind. Scalping trips last seconds, so the window is shifted by the drift: it can miss the true extreme or include prices after the exit. Fix: filter on `ts_local` (keep a widened `ts` bound for chunk pruning), or convert the trip times by the recorded clock offset.

R-07 | P2 (risk) | crates/bot_core/src/platform/terminal/journal.rs:394-399 | `List` issues one sequential `min/max` query on `pf_trades` per trip (up to `MAX_ROWS = 500`). On a 90-day view that is 500 round trips over compressed hypertable chunks per page load. Fix: one query over `unnest($symbols, $from, $to)` with a lateral join, or run them concurrently with a bounded `buffer_unordered`.

R-08 | P2 (nit) | dashboard/components/terminal/PositionCalc.tsx:137-143 | An applied `sizeOverride` follows the levels only while a `calc` widget is mounted. The default layout has none, and the levels are also moved by dragging the lines on a chart (PositionTool.tsx:87-91). With the calc widget removed after "use size", dragging the stop keeps the old size, now above the risk budget. Fix: move the follow logic into a `usePosCalc.subscribe` (module level or in `useTmFeed`) so it does not depend on the widget being mounted.

R-09 | P2 (nit) | dashboard/components/terminal/PositionTool.tsx:26-41 + Chart.tsx:78,104 | `usePositionTool` runs its effects before CandleChart's chart-creation effect (the hook is called first), so on mount `series.current` is null and the lines effect returns. Lines appear only after a dependency changes (equity, levels). A chart added while calc levels exist (add widget, open a layout) shows no tool lines while equity is flat. Fix: call the hook after the chart effect, or add a "chart ready" state to the deps.

R-10 | P2 (nit) | dashboard/components/terminal/Workspace.tsx:211-223,242-251 | Switching layouts within 600 ms of an edit drops that edit. `open()` sets `dirty=false` and the name change clears the pending timer. Separately, if `loadLayouts()` fails on open (null), the UI runs on the default layout under the name "Default". The first edit then saves it over the stored "Default" layout once the terminal answers again. Fix: flush the pending save before switching. While the load failed, do not persist (or use a scratch name).

R-11 | P2 (nit) | dashboard/lib/workspace.ts:79,123-126 + Workspace.tsx:236-240 | `sanitize` keeps any chart symbol string, and `adopt` then moves the trading symbol to it via `linkedTradingSymbol`. A stored layout whose linked chart symbol is no longer in `instruments` switches the feed to an unknown symbol on load. `currentInstrument()` is then undefined and order entry stays dead with no message. Fix: in `adopt`, only call `setSymbol` when the symbol is in `useTmStore.getState().instruments`.

R-12 | P2 (nit) | crates/bot_core/src/platform/terminal/journal.rs:188-192 + dashboard/lib/journal.ts:65 | A trip with `net == 0` counts as a loss in `day_stats`, so win rate and wins/losses disagree with "breakeven". Fix: count `net == 0` as neither, or document it.

Pointers for the other reviewers (not full findings):
- security: `check_note` (dashboard_api/src/terminal.rs, `snapshot_url`) accepts `http://localhost.evil.example/...` and `http://127.0.0.1.nip.io/...` via `starts_with`. Parse the URL and compare the host.
- security: the CSV injection guard (lib/journal.ts:101) does not cover a leading `\t` / `\r`, which OWASP lists as well.
- design: PositionTool.tsx:104 has misaligned indentation; contract sizes come from two sources (engine `Instrument.contract_size` for day stats, `Decimal::try_from(f64)` of the DTO in bin/terminal.rs for the journal).

### Verified OK (no finding)
- positionMath: loss per coin = |entry - SL| + taker x (entry + SL), gain = |TP - entry| - taker x (entry + TP), both legs taker, symmetric for shorts. Rounds down to the lot (`floorTo`), with an RR / leverage / target-side check. The tests are hand-computed.
- journal `build`: averaging (`o.avg` weighted by remaining position), partial exits, flip with pro-rata fee split, contract size in gross, `max_qty`, stable id, per-symbol isolation. `day_stats` drawdown from a running peak starting at 0. MAE/MFE sign for shorts (`(e - high)`, `(e - low)`) is correct.
- Workspace link groups: `retarget` / `followTrading` / `linkedTradingSymbol`, with null group = self only. A trading widget in a null group still moves the feed symbol (`isTrading(w)` in `retargetWidget`).
- zustand selectors: no array/object-constructing selectors (LockScreen filters outside the selector; ControlStrip `override` returns a stored object or null). The per-symbol settings subscriber skips the load transition and saves only after `settingsFor === symbol`.
- Hotkey capture `stopPropagation` keeps the window listener from firing while rebinding.
- DTO sync: `TmRoundTripDto`, `TmJournalNoteDto`, `TmJournalRowDto`, `TmDayStatsDto`, `TmSettingDto`, `TmAccountDto.daily_profit_lock` match `dashboard/types/index.ts` field for field (types, optionality, names).
- API validation: JWT on every new route, `days` 1..90, tag whitelist, text caps, `risk >= 0` finite, layout name regex + 64 KiB object body, 50-layout cap.
- Migration 022 was edited in place, but this is documented (not yet in `_sqlx_migrations`, all `IF NOT EXISTS`; HANDOFF.md:20).

### ACs checked (plan F2-12..F2-15): 4/4 implemented
- F2-12: met. Grid, link groups, named layouts, per-symbol settings server-side. R-01, R-02, R-10, R-11 degrade it.
- F2-13: met. Size coin/USDT/contracts on the lot grid, loss at SL with fees, gain, RR, leverage, use size, drag tool. R-08 and R-09 degrade it.
- F2-14: met in code. Lock screen with reason, unlock time and no override, profit lock, strip. The countdown is broken (R-03). The lock-screen browser check moved to F2-V02 was **not** done here (read-only, no browser). It is still open for QA.
- F2-15: met. Trips, gross/fees/net, R, duration, MAE/MFE, tags, notes/emotion/IF-THEN/better, snapshot, review by setup/hour/weekday, CSV. Accuracy is limited by R-05 and R-06.

### Commands run
```
node dashboard/lib/{journal,positionMath,tape,workspace}.test.mjs   -> each: fail 0, cancelled 0, skipped 0
npx tsc --noEmit                                                   -> TypeScript: No errors found
npx next lint                                                      -> Errors: 0 | Warnings: 0
docker rust:1-bookworm cargo test -p bot_core --lib platform::terminal
  -> test result: ok. 27 passed; 0 failed; 2 ignored (scratch-DB tests)
docker cargo test -p dashboard_api --lib terminal
  -> test result: ok. 10 passed; 0 failed
node repro (workspace.ts): bind sellAsk="a" -> buyBid="a" sellAsk="" ; actionFor("a") = buyBid   (R-01)
node repro: sanitizeHotkeys({...DEFAULT_HOTKEYS, buyMkt:"shift"}); actionFor("Shift") = buyMkt  (R-02)
```

### Trap-worthy for known-traps.md
- "Sanitize-after-edit" for user key maps: when a sanitizer fills empty values with defaults and dedupes in a fixed order, a rebind can be silently reverted. For trading hotkeys this sends an order in the opposite direction. Test rebinding to an earlier action's key.
- Round trips rebuilt from a time-windowed or LIMITed fill history must be seeded with the position at the cut, or exit fills turn into phantom opposite-side trips.
- Do not join host-clock fills against `pf_*.ts` (venue clock). Use `ts_local`.
