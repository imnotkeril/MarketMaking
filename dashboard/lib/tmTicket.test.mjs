// Ticket and order texts of the terminal (TERM-03). Run: node dashboard/lib/tmTicket.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { isWaiting, levelOf, orderText, ticketOrder } from "./tmTicket.ts";

const limit = { kind: "limit", price: 100, trigger: null };
const stop = { kind: "stop_market", price: null, trigger: 105 };
const stopLimit = { kind: "stop_limit", price: 106, trigger: 105, triggered: false };

test("a stop-limit sits at its trigger until that trades, then at its price", () => {
  assert.deepEqual([isWaiting(stopLimit), levelOf(stopLimit)], [true, 105]);
  const hit = { ...stopLimit, triggered: true };
  assert.deepEqual([isWaiting(hit), levelOf(hit)], [false, 106]);
  assert.deepEqual([isWaiting(stop), levelOf(stop)], [true, 105]);
  assert.deepEqual([isWaiting(limit), levelOf(limit)], [false, 100]);
});

test("the list says what the order is", () => {
  assert.equal(orderText(limit), "@ 100");
  assert.equal(orderText({ ...limit, tif: "fok" }), "@ 100 FOK");
  assert.equal(orderText(stop), "stop 105");
  assert.equal(orderText({ ...stop, protective: true }), "SL 105");
  assert.equal(orderText(stopLimit), "stop 105 → @ 106");
  assert.equal(orderText({ ...stopLimit, triggered: true }), "@ 106 (stop 105 hit)");
  assert.equal(orderText({ kind: "market", price: null, trigger: null }), "market");
});

test("the ticket sends only what is complete", () => {
  assert.deepEqual(ticketOrder("limit", "100", ""), { kind: "limit", tif: "gtc", price: 100 });
  assert.deepEqual(ticketOrder("fok", "100", "99"), { kind: "limit", tif: "fok", price: 100 });
  assert.deepEqual(ticketOrder("stop_limit", "106", "105"), { kind: "stop_limit", tif: "gtc", price: 106, trigger: 105 });
  assert.equal(ticketOrder("fok", "", ""), "Enter a limit price");
  assert.equal(ticketOrder("limit", "-1", ""), "Enter a limit price");
  assert.equal(ticketOrder("stop_limit", "106", ""), "Enter a trigger price");
});
