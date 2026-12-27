// Strategies page helper tests (F3-23). Run: node dashboard/lib/stFormat.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  ageS,
  dataHealth,
  errorText,
  feedStatus,
  instrumentShort,
  knownEquity,
  lossUsedPct,
  money,
  needsPin,
  openPositions,
  price,
  quantity,
  reasons,
  resultText,
  rowActions,
  runningCount,
  sharePct,
  signedBps,
  signedMoney,
  stateBadges,
  uptime,
  utcShort,
} from "./stFormat.ts";

const inst = (over = {}) => ({
  state: "running",
  alive: true,
  killed: false,
  locked: false,
  halt_reason: null,
  lock_reason: null,
  reason: null,
  desired_state: "running",
  updated_at: "2026-12-15T10:00:00Z",
  unsaved_writes: 0,
  capture: "off",
  equity: 10_000,
  ...over,
});
const labels = (i) => stateBadges(i).map((b) => b.label);
const NOW = "2026-12-15T10:00:01Z";

test("feed: live, stale, down, never seen, host without the API", () => {
  const f = { lastMs: 1_000, nowMs: 3_000, connected: true, failed: false, noApi: false };
  assert.equal(feedStatus(f), "live");
  assert.equal(feedStatus({ ...f, nowMs: 6_000 }), "live");
  assert.equal(feedStatus({ ...f, nowMs: 6_001 }), "stale");
  assert.equal(feedStatus({ ...f, nowMs: 60_000, connected: false, failed: true }), "down");
  assert.equal(feedStatus({ ...f, lastMs: null }), "connecting");
  assert.equal(feedStatus({ ...f, lastMs: null, connected: false, failed: true }), "down");
  assert.equal(feedStatus({ ...f, lastMs: null, connected: false, failed: true, noApi: true }), "no_api");
});

test("state: an unknown name is shown as it is", () => {
  assert.deepEqual(stateBadges(inst()), [{ label: "running", tone: "buy" }]);
  assert.deepEqual(stateBadges(inst({ state: "closing" })), [{ label: "closing", tone: "warn" }]);
  assert.deepEqual(stateBadges(inst({ state: "hibernating" })), [{ label: "hibernating", tone: "neutral" }]);
  assert.deepEqual(labels(inst({ state: "" })), ["unknown"]);
});

test("state: a halted or ended instance is never green", () => {
  assert.deepEqual(stateBadges(inst({ killed: true, halt_reason: "kill switch: x" })), [
    { label: "killed", tone: "sell" },
    { label: "running", tone: "neutral" },
  ]);
  assert.deepEqual(labels(inst({ locked: true })), ["locked", "running"]);
  assert.deepEqual(labels(inst({ halt_reason: "host locked until ..." })), ["locked", "running"]);
  assert.deepEqual(stateBadges(inst({ alive: false })), [{ label: "not running", tone: "neutral" }]);
  assert.deepEqual(labels(inst({ alive: false, state: "blocked" })), ["blocked"]);
});

test("reasons: each once", () => {
  assert.deepEqual(reasons(inst()), []);
  assert.deepEqual(reasons(inst({ halt_reason: "kill switch: test", lock_reason: "kill switch: test" })), ["kill switch: test"]);
  assert.deepEqual(reasons(inst({ halt_reason: "a", reason: "b" })), ["a", "b"]);
});

test("actions: kill is offered unless it is surely killed", () => {
  assert.deepEqual(rowActions(inst(), true), ["stop", "kill"]);
  assert.deepEqual(rowActions(inst({ killed: true }), true), ["stop", "clear_kill"]);
  assert.deepEqual(rowActions(inst({ killed: true }), false), ["stop", "clear_kill", "kill"]);
  assert.deepEqual(rowActions(inst({ alive: false, desired_state: "stopped" }), true), ["start", "kill"]);
  // the wish is stored, the task still ends
  assert.deepEqual(rowActions(inst({ desired_state: "stopped" }), true), ["start", "stop", "kill"]);
  // database not read yet
  assert.deepEqual(rowActions(inst({ alive: false, desired_state: "" }), true), ["start", "stop", "kill"]);
});

test("PIN: only the direction that lets it trade", () => {
  for (const a of ["stop", "kill", "kill_all"]) assert.equal(needsPin(a), false, a);
  for (const a of ["start", "clear_kill", "clear_kill_all", "lifecycle"]) assert.equal(needsPin(a), true, a);
});

test("unknown is not zero", () => {
  assert.equal(knownEquity(inst({ alive: false, equity: 0 })), null);
  assert.equal(knownEquity(inst({ alive: false, equity: 9_900 })), 9_900);
  assert.equal(knownEquity(inst({ equity: 0 })), 0);
  assert.equal(openPositions([{ qty: 0 }, { qty: -1 }]).length, 1);
});

test("limits", () => {
  assert.equal(lossUsedPct(-150, 300), 50);
  assert.equal(lossUsedPct(-400, 300).toFixed(1), "133.3");
  assert.equal(lossUsedPct(20, 300), 0);
  assert.equal(lossUsedPct(null, 300), null);
  assert.equal(lossUsedPct(-1, 0), null);
  assert.equal(sharePct(5_000, 20_000), 25);
  assert.equal(sharePct(5_000, 0), null);
});

test("data health: worst first", () => {
  assert.equal(dataHealth(inst(), NOW).label, "ok");
  assert.deepEqual(dataHealth(inst(), "2026-12-15T10:00:12Z"), { label: "late 12 s", tone: "warn" });
  assert.deepEqual(dataHealth(inst(), "2026-12-15T10:02:00Z"), { label: "silent 2m", tone: "sell" });
  assert.equal(dataHealth(inst({ unsaved_writes: 3 }), NOW).tone, "sell");
  assert.equal(dataHealth(inst({ capture: "failed" }), NOW).tone, "warn");
  assert.equal(dataHealth(inst({ alive: false }), "2026-12-16T10:00:00Z").tone, "neutral");
  assert.equal(dataHealth(inst({ updated_at: "" }), NOW).tone, "sell");
});

test("answers of commands", () => {
  const start = resultText({ id: "mm-eth", action: "start", changed: true, effect: "after_restart", message: "it comes back with the next start of the host" });
  assert.equal(start.title, "Start mm-eth: done");
  assert.match(start.note, /Not running now\. mm-eth comes back only with the next start/);
  const again = resultText({ id: null, action: "kill_all", changed: false, effect: "now", message: "m" });
  assert.match(again.title, /^Kill all: nothing changed/);
  assert.equal(again.note, null);
  assert.equal(errorText(403, { error: "wrong_pin", message: "Incorrect PIN" }), "Incorrect PIN");
  assert.match(errorText(504, { error: "timeout", message: "the host did not answer in time" }), /may still go on/);
  assert.match(errorText(403, null), /allowed_origins/);
  assert.match(errorText(404, null), /no control API/);
  assert.equal(errorText(502, null), "The host answered 502.");
});

test("formats", () => {
  assert.equal(money(10012.5), "$10,012.50");
  assert.equal(money(-3), "-$3.00");
  assert.equal(money(null), "–");
  assert.equal(money(NaN), "–");
  assert.equal(signedMoney(12.5), "+$12.50");
  assert.equal(signedMoney(-1234.5), "-$1,234.50");
  assert.equal(signedMoney(-0.001), "$0.00");
  assert.equal(signedMoney(undefined), "–");
  assert.equal(quantity(0.015), "0.015");
  assert.equal(price(3900.1), "3,900.10");
  assert.equal(price(0.012345), "0.012345");
  assert.equal(ageS("2026-12-15T10:00:00Z", "2026-12-15T11:00:00Z"), 3600);
  assert.equal(ageS(null, NOW), null);
  assert.equal(ageS("2026-12-15T10:00:05Z", NOW), 0);
  assert.deepEqual([45, 720, 18_720, 273_600, null].map(uptime), ["45s", "12m", "5h 12m", "3d 4h", "–"]);
  assert.equal(instrumentShort("binance_usdm:ETHUSDT:perp"), "ETHUSDT perp");
  assert.equal(instrumentShort("odd"), "odd");
});

test("formats of the instance page (F3-24)", () => {
  assert.equal(signedBps(1.254), "+1.25 bps");
  assert.equal(signedBps(-0.5, 1), "-0.5 bps");
  assert.equal(signedBps(-0.001), "0.00 bps");
  assert.equal(signedBps(null), "–");
  assert.equal(utcShort("2026-12-15T10:00:01.5Z"), "12-15 10:00:01");
  assert.equal(utcShort("2026-12-15T10:00:01+09:00"), "12-15 01:00:01");
  assert.equal(utcShort(null), "–");
  assert.equal(utcShort("soon"), "soon");
});

test("a killed instance does not count as running", () => {
  assert.equal(runningCount([inst(), inst({ killed: true }), inst({ alive: false }), inst({ alive: false, killed: true })]), 1);
  assert.equal(runningCount([]), 0);
});
