// Instance page model tests (F3-24). Run: node dashboard/components/strategies/detail/model.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { candleSources, cvdView, deepest, drawdown, fillMarks, gridView, isOpen, markoutRows, mmView, num, pairsView, paramRows, plain, pnlSplit } from "./model.ts";

const near = (a, b, eps = 1e-9) => assert.ok(Math.abs(a - b) < eps, `${a} is not ${b}`);

test("numbers: decimal strings, nothing else", () => {
  assert.equal(num("1.50"), 1.5);
  assert.equal(num(0), 0);
  for (const v of [null, undefined, "", " ", "x", NaN, {}, [], true]) assert.equal(num(v), null);
});

test("drawdown counts from the highest point so far", () => {
  const d = drawdown([100, 110, 90, 105, 120].map((equity, i) => ({ ts: String(i), equity })));
  assert.deepEqual(d.map((p) => p.usd), [0, 0, -20, -5, 0]);
  assert.equal(deepest(d), -20);
  assert.equal(deepest([]), 0);
});

test("the parts of the split add up to the P&L", () => {
  const rows = pnlSplit({ pnl: "-5", spread: "10", inventory: "-3", fees: "12.5", funding: "0.5", unattributed: "0" });
  assert.equal(rows.reduce((s, r) => s + r.usd, 0), -5);
  assert.equal(rows.find((r) => r.label === "Fees").usd, -12.5);
  assert.ok(Object.is(pnlSplit({ fees: "0" }).find((r) => r.label === "Fees").usd, 0), "no minus zero");
});

test("markouts by horizon", () => {
  const rows = markoutRows({ 30: { fills: 2, bps: "-1.5", usd: "-3" }, 5: { fills: 3, bps: "0.2", usd: "1" } });
  assert.deepEqual(rows.map((r) => [r.seconds, r.bps]), [[5, 0.2], [30, -1.5]]);
  assert.deepEqual(markoutRows(null), []);
});

test("candles: one chart for the venues of one pair, two for a pair trade", () => {
  const mm = candleSources(["binance_spot:ETHUSDT:spot", "coinbase_spot:ETH-USDT:spot", "kraken_spot:ETH/USDT:spot"]);
  assert.equal(mm.length, 1);
  assert.equal(mm[0].instruments.length, 3);
  assert.equal(mm[0].label, "ETHUSDT spot");
  const pairs = candleSources(["binance_usdm:ETHUSDT:perp", "binance_usdm:BTCUSDT:perp"]);
  assert.deepEqual(pairs.map((s) => s.key), ["usdm:ETHUSDT", "usdm:BTCUSDT"]);
  assert.match(pairs[0].url, /fapi\.binance\.com/);
  assert.match(candleSources(["kraken_spot:ETH/USDT:spot"])[0].label, /Binance candles/);
  assert.deepEqual(candleSources(["odd"]), []);
  assert.equal(candleSources(["okx:BTC-USDT-SWAP:perp"])[0].key, "usdm:BTCUSDT");
});

test("fills of one bar and side are one mark", () => {
  const f = (ts, side, qty) => ({ ts: `2026-12-15T10:0${ts}Z`, side, qty });
  const marks = fillMarks([f("1:30", "SELL", 1), f("0:40", "BUY", 2), f("0:10", "BUY", 1), { ts: "x", side: "BUY", qty: 1 }], 60_000);
  assert.deepEqual(marks.map((m) => [new Date(m.t).getUTCMinutes(), m.side, m.fills, m.qty]), [[0, "BUY", 2, 3], [1, "SELL", 1, 1]]);
});

test("an order with an unknown status is open", () => {
  assert.deepEqual(["pending", "open", "partially_filled", "odd", "filled", "cancelled", "rejected"].filter((status) => isOpen({ status })), ["pending", "open", "partially_filled", "odd"]);
});

test("parameters: defaults of the schema under the config", () => {
  const rows = paramRows({ b: "2", extra: 1 }, { properties: { a: { default: 5, description: "A." }, b: { default: "1" } } });
  assert.deepEqual(rows.map((r) => [r.name, r.value, r.isDefault]), [["a", 5, true], ["b", "2", false], ["extra", 1, false]]);
  assert.equal(rows[0].description, "A.");
  assert.equal(paramRows({ a: 1 }, null).length, 1);
});

test("plain text of any value", () => {
  assert.equal(plain(null), "–");
  assert.equal(plain(false), "false");
  assert.equal(plain([]), "none");
  assert.equal(plain({ type: "stopped", reason: "kill" }), "type: stopped, reason: kill");
  assert.equal(plain({ a: { b: 1 } }), 'a: {"b":1}');
});

const GRID = {
  phase: { type: "active" },
  ladder: {
    levels: ["99", "100", "101"],
    cells: [{ buy: "1", sell: "0", retry_at: null }, { buy: "0", sell: "1", retry_at: null }],
    unit: "1",
    cap: "3",
    active_at: "2026-12-15T10:00:00Z",
    base_var: "0.00000001",
  },
  orders: { x: { cell: 0, side: "BUY", price: "99.01", left: "1", reduce_only: false }, y: { cell: 1, side: "SELL", price: "101", left: "0.5", reduce_only: true } },
  closing: null,
  position: "0.5",
  mids: ["100.1", "100.2"],
  var: "0.00000004",
  note: "grid built",
};

test("grid: levels from the top, orders at the nearest level", () => {
  const g = gridView(GRID);
  assert.deepEqual(g.levels.map((l) => l.price), [101, 100, 99]);
  assert.deepEqual(g.levels[0].orders, [{ side: "SELL", left: 0.5, reduceOnly: true }]);
  assert.equal(g.levels[2].orders[0].side, "BUY");
  assert.equal(g.mid, 100.2);
  near(g.vol, 2);
  near(g.baseVol, 1);
  const waiting = gridView({ ...GRID, phase: { type: "waiting", until: "2026-12-15T11:00:00Z" }, ladder: null, var: null });
  assert.equal(waiting.levels.length, 0);
  assert.equal(waiting.until, "2026-12-15T11:00:00Z");
  assert.equal(waiting.vol, null);
});

// ln a = 0.5 + 0.8 ln b + s, where s halves every minute after an alternating kick.
function pairBars(n) {
  let s = 0;
  return Array.from({ length: n }, (_, i) => {
    s = s * 0.5 + (i % 3 === 0 ? 0.001 : i % 3 === 1 ? -0.0007 : 0.0002);
    const b = 90_000 * Math.exp(0.01 * Math.sin(i / 9));
    return { minute: 1_000 + i, close: [String(Math.exp(0.5 + 0.8 * Math.log(b) + s)), String(b)] };
  });
}
const PAIR_PARAMS = { window_mins: 100, entry_z: "2", exit_z: "0.5", stop_z: "4" };

test("pairs: too few closes give no z", () => {
  const p = pairsView({ bars: pairBars(90), phase: { type: "idle" }, live: [null, null], armed: true }, PAIR_PARAMS);
  assert.deepEqual([p.need, p.bars, p.model, p.z.length], [90, 90, null, 0]);
});

test("pairs: the fit finds the relation, the last close is not part of it", () => {
  const bars = pairBars(100);
  const p = pairsView({ bars, phase: { type: "idle" }, live: [null, null], armed: false }, PAIR_PARAMS);
  near(p.model.beta, 0.8, 0.03);
  assert.equal(p.frozen, false);
  assert.equal(p.armed, false);
  assert.equal(p.z.length, 100);
  assert.equal(p.z[0].t, 1_001 * 60_000);
  bars[99].close[0] = String(Number(bars[99].close[0]) * 1.1);
  const shocked = pairsView({ bars, phase: { type: "idle" }, live: [null, null], armed: false }, PAIR_PARAMS);
  near(shocked.model.beta, p.model.beta);
  assert.ok(shocked.z[99].z > 20);
});

test("pairs: an open trade keeps its own model", () => {
  const model = { alpha: "0.5", beta: "0.8", sigma: "0.001", half_life_mins: "12.5" };
  const p = pairsView({ bars: pairBars(3), phase: { type: "holding", model, target: ["1", "-1"], time_stop: "2026-12-15T11:00:00Z" }, live: [null, null], armed: true }, PAIR_PARAMS);
  assert.equal(p.frozen, true);
  assert.equal(p.model.halfLife, 12.5);
  assert.equal(p.timeStop, "2026-12-15T11:00:00Z");
  near(p.z[0].z, 1, 1e-6);
});

test("cvd: extremes with and without a trade", () => {
  const flat = cvdView({ trade: null, cvd: "-12.5", level_low: "100", level_high: null });
  assert.deepEqual([flat.cvd, flat.low, flat.high, flat.trade], [-12.5, 100, null, null]);
  assert.deepEqual(flat.levels.map((l) => l.label), ["Swing low"]);
  const open = cvdView({
    trade: { side: "BUY", ordered: "1", filled: "1", level: "98", break_even: "0", best: "101", targets: [{ price: "103", left: "0", id: null }, { price: "106", left: "0.3", id: "x" }], closing: false },
    cvd: "1",
    level_low: "100",
    level_high: "105",
  });
  assert.deepEqual(open.levels.map((l) => l.label), ["Target 2", "Swing high", "Target 1, filled", "Best price", "Swing low", "Stop"]);
});

test("mm: quotes by venue, sides without room are optional", () => {
  const m = mmView({ regime: "Ranging", net: "-0.5", quotes: { kraken: ["100", "100.1"], binance: ["100", "0"] } });
  assert.deepEqual(m.quotes.map((q) => q.venue), ["binance", "kraken"]);
  assert.equal(m.quotes[0].ask, null);
  near(m.quotes[1].spreadBps, 9.995, 0.001);
  assert.deepEqual(m.quotes[0].noRoom, []);
  const tight = mmView({ regime: null, net: "0", quotes: {}, no_room: { coinbase: ["BUY"] } });
  assert.deepEqual(tight.quotes, [{ venue: "coinbase", bid: null, ask: null, spreadBps: null, noRoom: ["BUY"] }]);
});

test("a snapshot of another shape has no view and breaks nothing", () => {
  const odd = [null, undefined, "x", 5, [], {}, { phase: "active" }, { bars: 1 }, { quotes: [] }, { entry: null, exit: null }];
  for (const s of odd) for (const view of [gridView, mmView, cvdView, (x) => pairsView(x, {})]) assert.equal(view(s), null, JSON.stringify(s));
  const broken = { phase: {}, ladder: { levels: "x" }, orders: { a: null, b: { price: "1" } }, mids: 3 };
  assert.equal(gridView(broken).phase, "unknown");
  assert.equal(pairsView({ bars: [null, { minute: 1 }, { minute: 2, close: ["0", "1"] }], phase: {} }, {}).bars, 0);
  assert.deepEqual(cvdView({ level_low: "x", level_high: {}, trade: 4 }).levels, []);
});
