// Stop preview of the ticket (TERM-01). Run: node dashboard/lib/tmStop.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { defaultStop, previewStop, stopOfOrder, toTick } from "./tmStop.ts";

test("the default stop is the one the server sets", () => {
  // the same numbers as should_set_the_default_stop_when_the_order_has_none (stop_tests.rs)
  assert.equal(defaultStop("BUY", 1000, 0.02, "0.10"), "980.0");
  assert.equal(defaultStop("SELL", 1000.1, 0.02, "0.10"), "1020.2");
  assert.equal(defaultStop("BUY", 0.00002, 0.9, "0.00001"), "0.00001");
  assert.equal(defaultStop("BUY", 0, 0.02, "0.1"), null);
});

test("a typed stop goes to the nearest tick", () => {
  assert.equal(toTick(99.96, "0.1"), "100.0");
  assert.equal(toTick(0.1 + 0.2, "0.1"), "0.3");
  assert.equal(toTick(12.3, "1"), "12");
});

const calc = { symbol: "BTCUSDT", qty: "0.1", side: "BUY", stop: "950.0" };

test("the calculator's stop goes with its symbol and side only", () => {
  assert.equal(stopOfOrder(calc, "BTCUSDT", "BUY"), "950.0");
  assert.equal(stopOfOrder(calc, "BTCUSDT", "SELL"), undefined);
  assert.equal(stopOfOrder(calc, "ETHUSDT", "BUY"), undefined);
  assert.equal(stopOfOrder(null, "BTCUSDT", "BUY"), undefined);
});

test("the preview: calculator, else the stop of the position, else the default", () => {
  const p = { symbol: "BTCUSDT", calc: null, position: null, bid: 1000, ask: 1000.1, pct: 0.02, tick: "0.1" };
  assert.deepEqual(previewStop("BUY", p), { price: "980.0", from: "auto" });
  assert.deepEqual(previewStop("SELL", p), { price: "1020.2", from: "auto" });
  assert.deepEqual(previewStop("BUY", { ...p, calc }), { price: "950.0", from: "calc" });
  assert.deepEqual(previewStop("SELL", { ...p, calc }), { price: "1020.2", from: "auto" });
  const long = { ...p, position: { qty: 1, stop: 970 } };
  assert.deepEqual(previewStop("BUY", long), { price: "970.0", from: "position" });
  assert.deepEqual(previewStop("BUY", { ...long, calc }), { price: "950.0", from: "calc" });
  assert.equal(previewStop("SELL", long), null, "it reduces");
  assert.deepEqual(previewStop("BUY", { ...p, position: { qty: 1, stop: null } }), { price: "980.0", from: "auto" });
  assert.equal(previewStop("BUY", { ...p, bid: null }), null);
});
