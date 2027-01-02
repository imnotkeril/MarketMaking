// Alerts of the terminal page (TERM-04). Run: node dashboard/lib/tmAlerts.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { alertBody, alertText, firedKeys, freshlyFired, linePrice, placeMarks } from "./tmAlerts.ts";

const base = { id: "a", symbol: "BTCUSDT", kind: "price", price: 100, ticks: null, pct: null, huge_only: false, secs: null, armed: true, fired_at: null };
const level = { ...base, kind: "level", ticks: 5 };
const wall = { ...base, kind: "density", price: null, pct: 1, secs: 10, huge_only: true };
const form = { kind: "price", price: "100.5", near: "5", unit: "ticks", pct: "1", secs: "10", hugeOnly: false, note: " x " };

test("a fired alert is told once, also when it fired while the page was closed", () => {
  const hit = { ...base, armed: false, fired_at: 7 };
  assert.deepEqual(freshlyFired([base, { ...hit, id: "b" }], []).map((a) => a.id), ["b"]);
  const seen = firedKeys([base, hit]);
  assert.deepEqual(seen, ["a@7"]);
  assert.deepEqual(freshlyFired([hit], seen), []);
  // armed again and fired again
  assert.deepEqual(freshlyFired([{ ...hit, fired_at: 9 }], seen).map((a) => a.fired_at), [9]);
});

test("the list says what an alert waits for", () => {
  assert.equal(alertText(base), "price 100");
  assert.equal(alertText(level), "within 5 ticks of 100");
  assert.equal(alertText({ ...level, ticks: null, pct: 0.5 }), "within 0.5% of 100");
  assert.equal(alertText(wall), "huge density within 1%, 10 s");
  assert.equal(alertText({ ...wall, huge_only: false, secs: 0 }), "big density within 1%");
});

test("only armed alerts with a price are lines on the chart of their symbol", () => {
  assert.equal(linePrice(base, "BTCUSDT"), 100);
  assert.equal(linePrice(level, "BTCUSDT"), 100);
  assert.equal(linePrice(base, "ETHUSDT"), null);
  assert.equal(linePrice({ ...base, armed: false }, "BTCUSDT"), null);
  assert.equal(linePrice(wall, "BTCUSDT"), null);
});

test("the form sends only what its kind needs, or says what is missing", () => {
  const ladder = { step: 5, density: { mode: "median", big: 20, huge: 60 } };
  assert.deepEqual(alertBody(form, ladder), { kind: "price", price: "100.5", note: "x" });
  assert.deepEqual(alertBody({ ...form, kind: "level" }, ladder), { kind: "level", price: "100.5", ticks: 5, note: "x" });
  assert.deepEqual(alertBody({ ...form, kind: "level", unit: "%", near: "0.5" }, ladder), { kind: "level", price: "100.5", pct: "0.5", note: "x" });
  assert.deepEqual(alertBody({ ...form, kind: "density", hugeOnly: true }, ladder), { kind: "density", pct: "1", secs: 10, huge_only: true, step: 5, density: ladder.density, note: "x" });
  assert.equal(alertBody({ ...form, price: "" }, ladder), "Enter a price");
  assert.equal(alertBody({ ...form, kind: "level", near: "0" }, ladder), "Enter the distance");
  assert.equal(alertBody({ ...form, kind: "level", near: "1.5" }, ladder), "Ticks are whole numbers");
  assert.equal(alertBody({ ...form, kind: "density", pct: "" }, ladder), "Enter the distance");
  assert.equal(alertBody({ ...form, kind: "density", secs: "-1" }, ladder), "Enter the seconds (0 or more)");
});

test("the labels of close alert lines stand side by side, far ones at the edge", () => {
  const m = (y, w = 40) => ({ y, w });
  assert.deepEqual(placeMarks([m(100), m(200)], 16, 400), [0, 0]);
  // same price, near price, and a third one that touches only the second
  assert.deepEqual(placeMarks([m(100), m(100), m(110)], 16, 400), [0, 42, 84]);
  assert.deepEqual(placeMarks([m(100), m(110), m(120)], 16, 400), [0, 42, 0]);
  // a free place between two labels is used only when the label fits in
  assert.deepEqual(placeMarks([m(100), m(110), m(120, 50), m(105, 10)], 16, 400), [0, 42, 84, 136]);
});

test("an alert line out of view has no label and takes no place", () => {
  assert.deepEqual(placeMarks([{ y: null, w: 40 }, { y: -3, w: 40 }, { y: 401, w: 40 }, { y: 400, w: 40 }], 16, 400), [null, null, null, 0]);
});
