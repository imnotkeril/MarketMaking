// Lab page helper tests (F4-08). Run: node dashboard/lib/labFormat.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  STALE_DAYS,
  bucketRows,
  pValue,
  periodSuffix,
  plain,
  bpsCi,
  ciTone,
  count,
  drawdownPoints,
  equityPoints,
  errorText,
  feedStatus,
  fixed,
  newestEvaluation,
  noRatioReason,
  parseExposure,
  parseGrid,
  powerSentence,
  prob,
  signed,
  sortBoard,
  thin,
  thinDeepest,
  utcDay,
  utcShort,
  verdictLabel,
  verdictRank,
  verdictTone,
  windowText,
  price,
  tradePrices,
  axisDate,
} from "./labFormat.ts";

const row = (verdict, dsr) => ({ verdict, metrics: dsr === undefined ? {} : { dsr } });

test("verdict order: evidence, no evidence, negative, other", () => {
  assert.deepEqual(["evidence", "no evidence", "negative", null, "weird"].map(verdictRank), [0, 1, 2, 3, 3]);
  assert.equal(verdictTone("evidence"), "buy");
  assert.equal(verdictTone("negative"), "sell");
  assert.equal(verdictTone("no evidence"), "warn");
  assert.equal(verdictTone(null), "neutral");
  assert.equal(verdictLabel(null), "not evaluated");
  assert.equal(verdictLabel("no evidence"), "no evidence");
});

test("sortBoard: verdict, then DSR descending, missing DSR last, no mutation", () => {
  const rows = [row("negative", 0.9), row("no evidence", 0.2), row("evidence", 0.7), row("no evidence", 0.6), row("no evidence"), row(null, 0.99)];
  const copy = [...rows];
  const out = sortBoard(rows);
  assert.deepEqual(rows, copy);
  assert.deepEqual(
    out.map((r) => [r.verdict, r.metrics.dsr ?? null]),
    [
      ["evidence", 0.7],
      ["no evidence", 0.6],
      ["no evidence", 0.2],
      ["no evidence", null],
      ["negative", 0.9],
      [null, 0.99],
    ],
  );
});

test("number formats show a dash for anything that is not a finite number", () => {
  assert.equal(fixed(1.234, 1), "1.2");
  assert.equal(fixed(null), "–");
  assert.equal(fixed(NaN), "–");
  assert.equal(fixed("3"), "–");
  assert.equal(signed(3.2), "+3.20");
  assert.equal(signed(-0.5), "-0.50");
  assert.equal(signed(0), "0.00");
  assert.equal(count(1234.4), "1,234");
  assert.equal(count(undefined), "–");
  assert.equal(prob(0.12345), "0.123");
});

test("bpsCi and ciTone", () => {
  assert.deepEqual(bpsCi(3.2, [0.1, 6.3]), { value: "+3.20", ci: "[0.10, 6.30]" });
  assert.deepEqual(bpsCi(-1, null), { value: "-1.00", ci: null });
  assert.deepEqual(bpsCi(1, [1, "x"]), { value: "+1.00", ci: null });
  assert.equal(ciTone(3, [0.1, 6]), "buy");
  assert.equal(ciTone(-3, [-6, -0.1]), "sell");
  assert.equal(ciTone(1, [-1, 3]), "neutral");
  assert.equal(ciTone(null, [1, 2]), "neutral");
  assert.equal(ciTone(2, null), "neutral");
});

test("time formats are UTC", () => {
  assert.equal(utcShort("2026-12-15T10:05:59Z"), "2026-12-15 10:05");
  assert.equal(utcShort("2026-12-15T23:30:00-02:00"), "2026-12-16 01:30");
  assert.equal(utcShort(null), "–");
  assert.equal(utcShort("not a date"), "not a date");
  assert.equal(utcDay("2026-12-15T10:05:59Z"), "2026-12-15");
  assert.equal(windowText("2026-12-12T09:04:00Z", "2026-12-15T00:00:00Z"), "2026-12-12 → 2026-12-15");
  assert.equal(windowText(null, "2026-12-15T00:00:00Z"), "– → 2026-12-15");
  assert.equal(windowText(undefined, undefined), "–");
  assert.equal(windowText(5, {}), "–");
});

test("feedStatus: down, no api, loading, empty, stale, ok", () => {
  const now = Date.parse("2026-12-30T00:00:00Z");
  const base = { status: 200, loading: false, total: 3, newestEvaluatedAt: "2026-12-29T00:00:00Z", nowMs: now };
  assert.equal(feedStatus({ ...base, status: 0 }), "down");
  assert.equal(feedStatus({ ...base, status: 404 }), "no_api");
  assert.equal(feedStatus({ ...base, status: 500 }), "down");
  assert.equal(feedStatus({ ...base, status: null, loading: true }), "loading");
  assert.equal(feedStatus({ ...base, total: 0 }), "empty");
  assert.equal(feedStatus({ ...base, total: null }), "empty");
  assert.equal(feedStatus(base), "ok");
  const old = new Date(now - (STALE_DAYS + 1) * 86_400_000).toISOString();
  assert.equal(feedStatus({ ...base, newestEvaluatedAt: old }), "stale");
  assert.equal(feedStatus({ ...base, newestEvaluatedAt: null }), "ok");
});

test("newestEvaluation", () => {
  assert.equal(newestEvaluation([]), null);
  assert.equal(
    newestEvaluation([{ evaluated_at: "2026-12-01T00:00:00Z" }, { evaluated_at: "2026-12-05T00:00:00Z" }, { evaluated_at: "bad" }]),
    "2026-12-05T00:00:00Z",
  );
});

test("errorText", () => {
  assert.equal(errorText(0, null), "No answer from the bot API.");
  assert.match(errorText(401, null), /expired/);
  assert.equal(errorText(404, { error: "unknown_hypothesis", message: "No hypothesis H99." }), "No hypothesis H99.");
  assert.match(errorText(404, null), /no lab API/);
  assert.equal(errorText(400, { error: "bad_request", message: "limit must be 1..1000" }), "limit must be 1..1000");
  assert.equal(errorText(502, null), "The bot API answered 502.");
});

test("powerSentence names the smallest detectable effect, or says it is unknown", () => {
  assert.match(powerSentence({ mde_bps: 4.26, oos_trades: 1200 }), /1,200 out-of-sample trades .* smaller than 4\.3 bps/);
  assert.match(powerSentence({ mde_bps: 2 }), /this sample/);
  assert.match(powerSentence({}), /not known yet/);
  assert.match(powerSentence({ mde_bps: null, oos_trades: 5 }), /not known yet/);
});

test("parseGrid reads axes, tolerates anything else", () => {
  const g = parseGrid({ sets: 8, axes: { entry_offset_bps: { values: [10, 20], src: "sheet" }, plain: [1, "a"], bad: 5 } });
  assert.equal(g.sets, 8);
  assert.deepEqual(g.axes, [
    { name: "entry_offset_bps", values: ["10", "20"], src: "sheet" },
    { name: "plain", values: ["1", "a"], src: null },
  ]);
  assert.deepEqual(parseGrid(null), { sets: null, axes: [] });
  assert.deepEqual(parseGrid([1]), { sets: null, axes: [] });
  assert.deepEqual(parseGrid({ sets: "x" }), { sets: null, axes: [] });
});

test("parseExposure orders by rule number and keeps unknown keys last", () => {
  const rows = parseExposure({
    other_note: { effect: "n" },
    rule4_subsecond: { exposed: true, effect: "four" },
    rule1_queue: { exposed: true, effect: "one" },
    rule5_quoting_latency: { exposed: false, effect: "five" },
  });
  assert.deepEqual(
    rows.map((r) => [r.rule, r.name, r.exposed]),
    [
      [1, "queue", true],
      [4, "subsecond", true],
      [5, "quoting latency", false],
      [null, "other note", null],
    ],
  );
  assert.equal(rows[0].effect, "one");
  assert.deepEqual(parseExposure(null), []);
  assert.deepEqual(parseExposure("x"), []);
  assert.equal(parseExposure({ rule2: "text" })[0].effect, "text");
});

test("thin keeps the ends and the limit", () => {
  const a = Array.from({ length: 1000 }, (_, i) => i);
  const t = thin(a, 100);
  assert.equal(t.length, 100);
  assert.equal(t[0], 0);
  assert.equal(t[99], 999);
  assert.equal(thin([1, 2, 3], 100).length, 3);
});

test("equityPoints sorts and drops bad points", () => {
  const out = equityPoints([
    { ts: "2026-12-02T00:00:00Z", net_bps: 2 },
    { ts: "bad", net_bps: 1 },
    { ts: "2026-12-01T00:00:00Z", net_bps: 1, fold: 0 },
    { ts: "2026-12-03T00:00:00Z", net_bps: null },
  ]);
  assert.deepEqual(
    out.map((p) => p.net_bps),
    [1, 2],
  );
  assert.deepEqual(equityPoints(null), []);
});

test("sharpe period and p-values", () => {
  assert.equal(periodSuffix("day"), "/d");
  assert.equal(periodSuffix("hour"), "/h");
  assert.equal(periodSuffix(undefined), "");
  assert.equal(pValue(0.0000123), "1.2e-5");
  assert.equal(pValue(0.05), "0.050");
  assert.equal(pValue(0), "0.000");
  assert.equal(pValue(null), "–");
});

test("buckets come in numeric order with bar shares; plain() flattens registry values", () => {
  const rows = bucketRows({ 10: { trades: 2, net_bps: -20 }, 2: { trades: 1, net_bps: 5 } }, "hour");
  assert.deepEqual(rows.map((r) => [r.label, r.share]), [["02:00", 0.25], ["10:00", 1]]);
  assert.equal(bucketRows({ 0: { trades: 1, net_bps: 0 } }, "weekday")[0].label, "Mon");
  assert.deepEqual(bucketRows(undefined, "hour"), []);
  assert.equal(plain(["a", "b"]), "a, b");
  assert.equal(plain(false), "false");
  assert.equal(plain(null), "–");
});

// labMetrics.fixture.json is cut from one real `lab.eval.evaluate` of synthetic bars runs (oos_equity as bare numbers).
const real = JSON.parse(readFileSync(new URL("./labMetrics.fixture.json", import.meta.url), "utf8"));
const curve = (values) => values.map((net_bps, i) => ({ ts: new Date(Date.UTC(2026, 0, 1, i)).toISOString(), net_bps }));

test("drawdown: running maximum from 0, its largest value is the stored max_drawdown_bps", () => {
  assert.deepEqual(drawdownPoints(curve([-2, 3, 1, 5, 0])).map((p) => p.dd), [2, 0, 2, 0, 5]);
  assert.deepEqual(drawdownPoints(null), []);
  const dd = drawdownPoints(curve(real.oos_equity));
  const max = Math.max(...dd.map((p) => p.dd));
  assert.ok(Math.abs(max - real.bars.max_drawdown_bps) < 1e-4, `${max} != ${real.bars.max_drawdown_bps}`);
  const thinned = thinDeepest(dd, 50);
  assert.equal(thinned.length, 50);
  assert.equal(Math.max(...thinned.map((p) => p.dd)), max);
  assert.deepEqual([thinned[0], thinned.at(-1)], [dd[0], dd.at(-1)]);
});

test("no OOS / IS ratio without a positive in-sample mean, with the reason", () => {
  assert.equal(noRatioReason(real.is_oos), null);
  const losing = real.folds.find((f) => f.is_mean_bps <= 0);
  assert.equal(noRatioReason(losing), "in-sample mean not positive");
  assert.equal(noRatioReason({ chosen: null }), "no set chosen");
  assert.equal(noRatioReason({ oos_is_ratio: null, is_mean_bps: 1, oos_mean_bps: null }), "no out-of-sample trades");
});

test("every metrics key the panels read is in the real result and still written by eval.py", () => {
  const py = ["../../research/lab/eval.py", "../../research/lab/engine/bars.py"].map((f) => readFileSync(new URL(f, import.meta.url), "utf8")).join("\n");
  const read = {
    is_oos: [real.is_oos, ["folds", "oos_trades", "is_mean_bps", "oos_mean_bps", "oos_is_ratio"]],
    folds: [real.folds[0], ["fold", "test_from", "test_to", "chosen", "is_trades", "is_mean_bps", "oos_trades", "oos_mean_bps", "oos_is_ratio"]],
    oos_by_set: [real.oos_by_set[0], ["set", "params", "trades", "net_bps", "net_bps_ci", "blocks", "folds_chosen"]],
    mae_mfe: [real.mae_mfe.mae_bps, ["n", "mean", "min", "p10", "p25", "p50", "p75", "p90", "max"]],
  };
  for (const [name, [object, keys]] of Object.entries(read)) {
    for (const k of [name, ...keys]) assert.ok(py.includes(`"${k}"`), `eval.py no longer writes "${k}"`);
    for (const k of keys) assert.ok(k in object, `${name}.${k} missing from the fixture`);
  }
  for (const k of ["oos_by_set_note", "mae_bps", "mfe_bps", "max_drawdown_bps"]) assert.ok(py.includes(`"${k}"`), k);
});

test("a sampled trade shows its own prices, else those of its only leg", () => {
  // As `eval.py` stores a bars trade: the prices are in `legs` (research/lab/engine/bars.py).
  const leg = { instrument: "binance_usdm:BTCUSDT", side: 1, qty: 0.1, entry_px: 101.5, exit_px: 99.25, funding_usd: 0 };
  assert.deepEqual(tradePrices({ legs: [leg] }), { entry: 101.5, exit: 99.25 });
  assert.deepEqual(tradePrices({ entry_price: 2978.4, exit_price: 2980 }), { entry: 2978.4, exit: 2980 });
  for (const none of [{ legs: [leg, leg] }, { legs: null }, {}]) assert.deepEqual(tradePrices(none), { entry: null, exit: null });
  const py = readFileSync(new URL("../../research/lab/engine/bars.py", import.meta.url), "utf8");
  for (const k of ["legs", "entry_px", "exit_px"]) assert.ok(py.includes(`"${k}"`), `bars.py no longer writes "${k}"`);
});

test("a price keeps its digits for a cheap coin", () => {
  assert.equal(price(97250.5), "97250.50");
  assert.equal(price(2978.4), "2978.40");
  assert.equal(price(0.0123456789), "0.0123457");
  assert.equal(price(101.5), "101.5");
  assert.equal(price(null), "–");
});

test("a time axis names the year once it covers more than one", () => {
  const t = Date.UTC(2026, 4, 20);
  assert.equal(axisDate(t, 40 * 86_400_000), "05-20");
  assert.equal(axisDate(t, 900 * 86_400_000), "2026-05");
});
