// History re-ask tests (S-04c). Run: node dashboard/lib/history.test.mjs (Node >= 22.6 strips the TS types).
import { test } from "node:test";
import assert from "node:assert/strict";
import { HistoryPacer, isPartial, sourceName } from "./history.ts";

const MIN = 60_000;

test("reads the partial mark of a source", () => {
  assert.equal(isPartial("rest+live (partial)"), true);
  assert.equal(isPartial("rest+live"), false);
  assert.equal(sourceName("rest+live (partial)"), "rest+live");
});

test("a complete history is never asked again", () => {
  const p = new HistoryPacer();
  assert.equal(p.due(0, false), false, "nothing known yet: the first load is not the pacer's");
  p.answer("recorded+live", 100, 0);
  assert.equal(p.state, "complete");
  assert.equal(p.due(99 * MIN, false), false);
});

test("a partial history is asked once a minute until it is complete", () => {
  const p = new HistoryPacer();
  let asks = 0;
  let pages = 5;
  p.answer("rest (partial)", pages, 0);
  for (let t = 0; t <= 10 * MIN; t += 1_000) {
    if (!p.due(t, false)) continue;
    asks += 1;
    pages += 20;
    p.answer(pages >= 60 ? "rest" : "rest (partial)", pages, t);
    if (asks === 1) assert.equal(t, MIN);
    if (asks === 2) assert.equal(t, 2 * MIN);
  }
  assert.equal(asks, 3);
  assert.equal(p.state, "complete");
});

test("stops when nothing new arrives, after slower and slower asks", () => {
  const p = new HistoryPacer();
  const at = [];
  p.answer("rest (partial)", 60, 0);
  for (let t = 0; t <= 600 * MIN; t += 1_000) {
    if (!p.due(t, false)) continue;
    at.push(t / MIN);
    p.answer(at.length === 2 ? null : "rest (partial)", 60, t); // an API error is no news either
  }
  assert.deepEqual(at, [1, 3, 7]);
  assert.equal(p.state, "stopped");
});

test("news resets the pace", () => {
  const p = new HistoryPacer();
  p.answer("rest (partial)", 10, 0);
  p.answer("rest (partial)", 10, MIN);
  assert.equal(p.due(2 * MIN, false), false, "waits two minutes after an idle ask");
  p.answer("rest (partial)", 30, 3 * MIN);
  assert.equal(p.due(4 * MIN, false), true);
});

test("a hidden tab does not ask, a shown one asks at once when it is due", () => {
  const p = new HistoryPacer();
  p.answer("rest (partial)", 10, 0);
  assert.equal(p.due(30 * MIN, true), false);
  assert.equal(p.due(30 * MIN, false), true);
});

test("live reloads between two asks do not count as idle asks", () => {
  const p = new HistoryPacer();
  p.answer("rest (partial)", 10, 0);
  for (let t = 5_000; t < MIN; t += 5_000) p.answer("rest (partial)", 10, t);
  assert.equal(p.state, "loading");
  assert.equal(p.due(MIN, false), true);
  p.answer("rest", 10, 5_000);
  assert.equal(p.state, "complete", "a complete answer always counts");
});

test("after the stop an answer with news starts it again", () => {
  const p = new HistoryPacer();
  p.answer("rest (partial)", 10, 0);
  for (const t of [1, 3, 7]) p.answer("rest (partial)", 10, t * MIN);
  assert.equal(p.state, "stopped");
  p.answer("rest (partial)", 10, 8 * MIN);
  assert.equal(p.state, "stopped");
  p.answer("rest (partial)", 11, 9 * MIN);
  assert.equal(p.state, "loading");
});

test("a history on hold has no trades yet and is asked again", () => {
  const p = new HistoryPacer();
  p.answer("none (partial)", -Infinity, 0);
  assert.equal(p.state, "loading");
  p.answer("none (partial)", -Infinity, MIN);
  assert.equal(p.state, "loading");
  p.answer("rest (partial)", -1_000, 3 * MIN);
  assert.equal(p.due(4 * MIN, false), true);
});

test("failed answers before the first good one change nothing", () => {
  const p = new HistoryPacer();
  p.answer(null, 0, 0);
  assert.equal(p.state, "complete");
  assert.equal(p.due(99 * MIN, false), false);
});
