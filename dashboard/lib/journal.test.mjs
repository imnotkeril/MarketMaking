// Journal helper tests (F2-15). Run: node dashboard/lib/journal.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { byHour, bySetup, byWeekday, duration, toCsv, totals, CSV_HEADER } from "./journal.ts";

// 2026-12-07 is a Monday
const at = (h, m = 0) => Date.UTC(2026, 11, 7, h, m);
const row = (id, net, h, tag, r = null, closed = true) => ({
  trip: { id, symbol: "BTCUSDT", long: true, open_ts: at(h), close_ts: closed ? at(h, 5) : null, max_qty: 0.01, entry_avg: 100, exit_avg: 101, gross: net + 0.1, fees: 0.1, net, fills: 2 },
  mae: -1,
  mfe: 2,
  r,
  note: tag === null ? null : { tag, notes: "", if_then: "", better: "", emotion: "", risk: null, snapshot_url: "" },
});

const rows = [row("a", 5, 9, "breakout", 1), row("b", -2, 9, "breakout", -0.5), row("c", 3, 14, null), row("d", -1, 14, "density_bounce"), row("e", 99, 15, "breakout", null, false)];

test("groups closed trips by setup, hour and weekday", () => {
  const s = bySetup(rows);
  const br = s.find((g) => g.key === "breakout");
  assert.deepEqual([br.trades, br.wins, br.net, br.winRate], [2, 1, 3, 0.5]);
  assert.equal(br.avgR, 0.25);
  assert.equal(s.find((g) => g.key === "untagged").trades, 1);
  assert.deepEqual(byHour(rows).map((g) => [g.key, g.trades]), [["09", 2], ["14", 2]]);
  assert.deepEqual(byWeekday(rows).map((g) => g.key), ["Mon"]);
  const t = totals(rows);
  assert.deepEqual([t.trades, t.net, t.avgR], [4, 5, 0.25]); // open trip e left out
  assert.equal(totals([]).trades, 0);
});

test("csv quotes text and neutralizes formulas", () => {
  const r = row("x", 1, 10, "other");
  r.note.notes = 'said "wait", then\nentered';
  r.note.if_then = "=HYPERLINK(1)";
  const csv = toCsv([r]);
  const [head, line] = csv.split("\n", 2);
  assert.equal(head, CSV_HEADER.join(","));
  assert.ok(csv.includes('"said ""wait"", then\nentered"'));
  assert.ok(csv.includes("'=HYPERLINK(1)"));
  assert.ok(line.startsWith("x,BTCUSDT,long,2026-12-07T10:00:00.000Z,2026-12-07T10:05:00.000Z,300,"));
  assert.ok(csv.endsWith("\n"));
});

test("duration formats", () => {
  assert.equal(duration(45_000), "45s");
  assert.equal(duration(125_000), "2m 05s");
  assert.equal(duration(3_720_000), "1h 02m");
});

test("csv neutralizes leading tab and CR", () => {
  const csv = toCsv([{ trip: { id: "x", symbol: "\tBTC", long: true, open_ts: 0, close_ts: 1, max_qty: 1, entry_qty: 1, exit_qty: 1, entry_avg: 1, exit_avg: 1, gross: 0, fees: 0, net: 0, fills: 2, contract_size: 1 }, mae: null, mfe: null, r: null, note: null }]);
  assert.ok(!csv.split("\n")[1].includes(",\tBTC"));
});
