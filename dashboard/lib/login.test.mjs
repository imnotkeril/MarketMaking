// Order of the two login servers (TERM-06). Run: node dashboard/lib/login.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { requestLogin } from "./login.ts";

const BOT = "http://bot";
const TM = "http://tm";

/** `answers`: per server a status with a body, or "down". */
function server(answers) {
  const asked = [];
  const send = async (url) => {
    asked.push(url);
    const a = answers[url.replace("/api/login", "")];
    if (a === "down") throw new TypeError("fetch failed");
    return new Response(a[1] === undefined ? "" : JSON.stringify(a[1]), { status: a[0] });
  };
  return { asked, login: () => requestLogin(BOT, TM, "operator", "pw", send) };
}

test("the bot is asked first and its token is enough", async () => {
  const s = server({ [BOT]: [200, { token: "b" }], [TM]: [200, { token: "t" }] });
  assert.deepEqual(await s.login(), { ok: true, token: "b" });
  assert.deepEqual(s.asked, [`${BOT}/api/login`]);
});

test("the terminal is asked only when the bot does not answer at all", async () => {
  const s = server({ [BOT]: "down", [TM]: [200, { token: "t" }] });
  assert.deepEqual(await s.login(), { ok: true, token: "t" });
  assert.deepEqual(s.asked, [`${BOT}/api/login`, `${TM}/api/login`]);
});

test("every answer of the bot is final: no second try", async () => {
  for (const [status, text] of [
    [401, "Invalid credentials"],
    [429, "Too many wrong passwords, wait a minute"],
    [403, "Login failed (HTTP 403)"],
    [500, "Login failed (HTTP 500)"],
    [503, "Login failed (HTTP 503)"],
    [200, "Login failed: the server sent no token"],
  ]) {
    const s = server({ [BOT]: [status], [TM]: [200, { token: "t" }] });
    assert.deepEqual(await s.login(), { ok: false, message: text }, String(status));
    assert.equal(s.asked.length, 1, String(status));
  }
});

test("the reason of the terminal is shown", async () => {
  const s = server({ [BOT]: "down", [TM]: [503, { error: "login is off" }] });
  assert.deepEqual(await s.login(), { ok: false, message: "login is off" });
});

test("a clear message when neither answers", async () => {
  const s = server({ [BOT]: "down", [TM]: "down" });
  const r = await s.login();
  assert.equal(r.ok, false);
  assert.match(r.message, /No server answers.*terminal \(http:\/\/tm\).*bot \(http:\/\/bot\)/);
});
