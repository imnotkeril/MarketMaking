/**
 * Login against two servers (TERM-06): the bot first; the terminal only when
 * the bot gives no answer at all. Any HTTP answer of the bot is final, so a
 * 401 or 429 is never retried at the terminal.
 * Pure (no store, no `@/` import) so that node can test it.
 */

/** A server that accepts the connection and then says nothing is not waited for longer. */
export const LOGIN_TIMEOUT_MS = 8000;

export type LoginAnswer = { ok: true; token: string } | { ok: false; message: string };

async function message(res: Response): Promise<string> {
  if (res.status === 401) return "Invalid credentials";
  if (res.status === 429) return "Too many wrong passwords, wait a minute";
  try {
    const { error } = (await res.json()) as { error?: unknown };
    if (typeof error === "string" && error) return error;
  } catch {
    /* no JSON body */
  }
  return `Login failed (HTTP ${res.status})`;
}

export async function requestLogin(
  botApi: string,
  terminalApi: string,
  username: string,
  password: string,
  send: typeof fetch = fetch,
): Promise<LoginAnswer> {
  for (const api of [botApi, terminalApi]) {
    let res: Response;
    try {
      res = await send(`${api}/api/login`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ username, password }),
        signal: AbortSignal.timeout(LOGIN_TIMEOUT_MS),
      });
    } catch {
      continue; // no answer at all: ask the next server
    }
    if (!res.ok) return { ok: false, message: await message(res) };
    try {
      const { token } = (await res.json()) as { token?: unknown };
      if (typeof token === "string" && token) return { ok: true, token };
    } catch {
      /* not JSON */
    }
    return { ok: false, message: "Login failed: the server sent no token" };
  }
  return { ok: false, message: `No server answers. Start the terminal (${terminalApi}) or the bot (${botApi}).` };
}
