// Workspace model tests (F2-12). Run: node dashboard/lib/workspace.test.mjs (Node >= 22.6 strips the TS types).
import { test } from "node:test";
import assert from "node:assert/strict";
import { actionFor, addWidget, applyGeometry, defaultLayout, followTrading, MAX_CHARTS, MAX_ROWS, rowsOf, retarget, sanitize, sanitizeHotkeys, DEFAULT_HOTKEYS } from "./workspace.ts";

test("retarget moves every chart of the link group and reports the trading link", () => {
  const l = defaultLayout("BTCUSDT");
  const r = retarget(l, "c2", "ETHUSDT");
  assert.equal(r.trading, true); // red holds the ladder
  const charts = r.layout.widgets.filter((w) => w.kind === "chart");
  assert.equal(charts.length, 3);
  assert.ok(charts.every((c) => c.symbol === "ETHUSDT"));
});

test("an unlinked or other-group chart retargets alone, without the trading symbol", () => {
  let l = defaultLayout("BTCUSDT");
  l = { ...l, widgets: l.widgets.map((w) => (w.id === "c3" ? { ...w, group: "blue" } : w.id === "c2" ? { ...w, group: null } : w)) };
  const a = retarget(l, "c3", "SOLUSDT");
  assert.equal(a.trading, false);
  assert.deepEqual(a.layout.widgets.filter((w) => w.kind === "chart").map((w) => w.symbol), ["BTCUSDT", "BTCUSDT", "SOLUSDT"]);
  const b = retarget(l, "c2", "XRPUSDT");
  assert.equal(b.trading, false);
  assert.deepEqual(b.layout.widgets.filter((w) => w.kind === "chart").map((w) => w.symbol), ["BTCUSDT", "XRPUSDT", "BTCUSDT"]);
});

test("followTrading retargets only charts grouped with a trading widget", () => {
  let l = defaultLayout("BTCUSDT");
  l = { ...l, widgets: l.widgets.map((w) => (w.id === "c3" ? { ...w, group: "green" } : w)) };
  const f = followTrading(l, "ETHUSDT");
  assert.deepEqual(f.widgets.filter((w) => w.kind === "chart").map((w) => w.symbol), ["ETHUSDT", "ETHUSDT", "BTCUSDT"]);
  assert.equal(followTrading(f, "ETHUSDT"), f); // no change -> same object
});

test("sanitize drops junk, caps charts, clamps into the grid", () => {
  const raw = {
    widgets: [
      { id: "a", kind: "ladder", x: 11, y: 0, w: 5, h: 99, group: "pink" },
      { kind: "nope" },
      ...Array.from({ length: 8 }, (_, i) => ({ id: `c${i}`, kind: "chart", x: 0, y: 0, w: 2, h: 2 })),
    ],
  };
  const s = sanitize(raw, "BTCUSDT");
  assert.equal(s.widgets.filter((w) => w.kind === "chart").length, MAX_CHARTS);
  const lad = s.widgets[0];
  // no "v": a v1 (12 x 12) layout, scaled x2 into the 24 grid
  assert.deepEqual([lad.x, lad.w, lad.h, lad.group], [14, 10, MAX_ROWS, null]);
  assert.equal(s.widgets[1].symbol, "BTCUSDT");
  assert.equal(sanitize("x", "BTCUSDT"), null);
  let l = defaultLayout("BTCUSDT");
  for (let i = 0; i < 5; i++) l = addWidget(l, "chart", "BTCUSDT");
  assert.equal(l.widgets.filter((w) => w.kind === "chart").length, MAX_CHARTS);
});

test("hotkey map: remap, duplicates, digits reserved", () => {
  const m = sanitizeHotkeys({ buyBid: "Q", sellAsk: "q", close: "3" });
  assert.equal(m.buyBid, "q");
  assert.equal(m.sellAsk, ""); // duplicate dropped
  assert.equal(m.close, "d"); // digits are size presets
  assert.equal(actionFor(m, "Q"), "buyBid");
  assert.equal(actionFor(DEFAULT_HOTKEYS, "="), "stepUp");
  assert.equal(actionFor(DEFAULT_HOTKEYS, " "), "cancelAll");
  assert.equal(actionFor(m, "a"), null);
});

test("a layout carries its trading symbol through the ladder group", async () => {
  const { linkedTradingSymbol } = await import("./workspace.ts");
  const l = retarget(defaultLayout("BTCUSDT"), "c1", "ETHUSDT").layout;
  assert.equal(linkedTradingSymbol(l), "ETHUSDT");
  const solo = { ...l, widgets: l.widgets.map((w) => ({ ...w, group: w.kind === "chart" ? "blue" : w.group })) };
  assert.equal(linkedTradingSymbol(solo), null);
});

test("hotkey remap onto a taken key: unbound stays unbound (R-01)", () => {
  // editor flow: sellAsk takes "a", buyBid loses it
  const m = sanitizeHotkeys({ ...DEFAULT_HOTKEYS, buyBid: "", sellAsk: "a" });
  assert.equal(m.sellAsk, "a");
  assert.equal(m.buyBid, "");
  assert.equal(actionFor(m, "a"), "sellAsk");
  // non-printable keys are refused
  const n = sanitizeHotkeys({ buyMkt: "shift", sellMkt: "tab" });
  assert.equal(n.buyMkt, DEFAULT_HOTKEYS.buyMkt);
  assert.equal(n.sellMkt, DEFAULT_HOTKEYS.sellMkt);
});

test("overlapping widgets are moved to a free spot; a full screen grows rows below", () => {
  const l = defaultLayout("BTCUSDT"); // fills the 24 x 24 screen
  const s = sanitize({ v: 2, widgets: [...l.widgets, { id: "k", kind: "calc", x: 16, y: 12, w: 8, h: 8 }] }, "BTCUSDT");
  const k = s.widgets.find((w) => w.id === "k");
  assert.deepEqual([k.x, k.y], [0, 24]);
  assert.equal(rowsOf(s), 32);
  const added = addWidget(l, "tape", "BTCUSDT").widgets.at(-1);
  assert.equal(added.y, 24);
});

test("v1 layouts scale x2; applyGeometry clamps and keeps identity when unchanged", () => {
  const v1 = sanitize({ v: 1, widgets: [{ id: "a", kind: "tape", x: 3, y: 2, w: 2, h: 5 }] }, "BTCUSDT");
  assert.deepEqual([v1.v, v1.widgets[0].x, v1.widgets[0].y, v1.widgets[0].w, v1.widgets[0].h], [2, 6, 4, 4, 10]);
  const l = defaultLayout("BTCUSDT");
  assert.equal(applyGeometry(l, l.widgets.map((w) => ({ i: w.id, x: w.x, y: w.y, w: w.w, h: w.h }))), l);
  const m = applyGeometry(l, [{ i: "tape", x: 30, y: 0, w: 1, h: 2 }]);
  const t = m.widgets.find((w) => w.id === "tape");
  assert.deepEqual([t.x, t.w, t.h], [22, 2, 3]);
});

test("a linked chart symbol that is not an instrument does not move the feed (R-11)", async () => {
  const { linkedTradingSymbol } = await import("./workspace.ts");
  const l = retarget(defaultLayout("BTCUSDT"), "c1", "GONEUSDT").layout;
  assert.equal(linkedTradingSymbol(l), "GONEUSDT");
  assert.equal(linkedTradingSymbol(l, ["BTCUSDT", "ETHUSDT"]), null);
  assert.equal(linkedTradingSymbol(l, ["GONEUSDT"]), "GONEUSDT");
});
