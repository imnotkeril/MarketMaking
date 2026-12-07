## Security

F2-V02: Phase F2 exit review of the manual PAPER trading terminal (order path, trade token, F2-12/14/15 routes). Read-only review: no product code changed, no containers touched, no DB access, no venue calls.

### Scope
- Commit range: `d0e34e6..0b0be85` (F2 approved -> F2-15), 47 files, +6668/-209.
- Files read: `crates/dashboard_api/src/terminal.rs`, `auth.rs`, `lib.rs` (`check_host_origin`, `cors_layer`, `guard`), `rest_handlers.rs` (`require_jwt`, `control`), `crates/bot_core/src/platform/terminal/{engine,account,risk,store,journal,klines}.rs`, `platform/exec/paper.rs` (`validate`, reduce-only clamp), `bin/terminal.rs`, `config.rs` (`check_secrets`), `dashboard/lib/tmApi.ts`, `dashboard/lib/journal.ts`, `dashboard/app/terminal/journal/page.tsx`, `docker-compose.yml` (all services), `config/terminal.yaml`.
- Not opened (per rules): `.env*`, GridBot `config.yaml`, `Полезное/`.

### Categories
| # | Category | Status | Notes |
|---|---|---|---|
| 1 | Access control | checked | Every `/api/tm/*` route except `/api/health` calls `require_jwt`; `/ws` validates `?token=`. `order` and `reverse` also need a trade token; `cancel`, `cancel_all`, `close` JWT only (by design, reduce-only). Single-user app, account id is server config, so no IDOR. See S-01. |
| 2 | Authentication / session | checked | HS256 + `Validation::default()` (alg pinned, `exp` checked). Constant-time PIN compare. Startup refuses a weak `JWT_SECRET` / `CONTROL_PIN` unless `MM_DEV_INSECURE=1` (never with live). Findings S-01, S-02, S-03. |
| 3 | Injection | checked | All SQL in `store.rs` / `journal.rs` is bound (`$n`); the only `format!` SQL interpolates the constant `ORDER_COLS`. Symbols are checked against the instrument list before use; klines query uses `reqwest` `.query()`. No shell, no template, no LLM. |
| 4 | XSS / CSRF / open redirect | checked | Auth is a Bearer header (no cookies), so classic CSRF does not apply; `Origin` allowlist + `Host` allowlist (DNS rebinding) on every request incl. the WS upgrade; CORS list-based. Journal text is rendered as React text (no `dangerouslySetInnerHTML` in `dashboard/`). Snapshot link is rendered only when it `startsWith("https://")` with `rel="noopener noreferrer"`; server rejects `javascript:`. |
| 5 | SSRF | checked | No user-supplied URL is fetched server-side. `snapshot_url` is stored and shown only. Klines / depth REST go to a constant Binance host with a validated symbol. |
| 6 | Uploads / deserialization | checked | No uploads. Layout / symbol settings bodies: JSON object, <= 64 KiB, layout count capped (`MAX_LAYOUTS`), name charset-limited. axum 0.8 default 2 MB body limit on every `Json` extractor. |
| 7 | Money (paper) | checked | Idempotency: write-ahead `INSERT ... ON CONFLICT (account, client_id) DO NOTHING` -> replay (`engine.rs:431-443`, `store.rs:53-66`). Risk gate runs before the engine (`account.rs:199-202`); locked -> only reducing orders (`risk.rs:118-121`), and a user-set `reduce_only` is clamped to the position by the paper engine (`paper.rs:261`, `sweep_reduce_only`), so it cannot flip a position while locked. Negative / zero qty passes the gate as "reducing" but is rejected by `paper.rs:226`. Reverse while locked is refused (qty 2x position is not reducing). |
| 8 | Secrets / data exposure | checked | `config/terminal.yaml` has no secrets; secrets only via compose env with `:?` guards; regex scan of the F2 diff found no keys. Errors returned to clients are validation strings or generic ("journal failed", "settings store failed"); klines/flow errors echo upstream text (low value). |
| 9 | Abuse / DoS | checked | PIN 5 failures/min (but see S-02); order rate 10/s in the gate; list endpoints clamped (`orders` 1..1000, `fills` 1..2160 h + LIMIT 1000, journal days 1..90 + 500 rows, flow window <= 6 h, clusters days 1..7). See S-04 and hardening notes. |
| 10 | Dependencies / config | checked (partial) | All compose ports bound to `127.0.0.1` (terminal `127.0.0.1:8086:8086`); `0.0.0.0` in `terminal.yaml` is the in-container bind only. `cargo-audit`, `gitleaks`, `detect-secrets` are not installed; `npm audit` skipped (network). |
| paper | Paper-only invariant | checked | `bin/terminal.rs` builds `BinanceUsdm` (public WS) + `PaperExecution` only; no `X-MBX-APIKEY`, signing, `/fapi/v1/order` or key env anywhere in `bin/terminal.rs`, `platform/terminal/**`, `connectors/binance*`. No path reaches a venue order API. |

### Tool commands
```
$ which cargo-audit gitleaks detect-secrets
which: no cargo-audit / gitleaks / detect-secrets  (not installed)
$ git diff d0e34e6..HEAD --stat | tail -1
 47 files changed, 6668 insertions(+), 209 deletions(-)
$ git diff d0e34e6..HEAD -U0 | grep -nE '^\+.*(sk_|AKIA|BEGIN .*PRIVATE|api[_-]?key\s*[:=]\s*.{16,}|secret\s*[:=]\s*.{16,})'
843:+    fn should_put_aggressor_volume_on_bid_or_ask_and_find_poc()   (false positive: "ask_")
```

### Findings
S-01 | P1 | crates/dashboard_api/src/auth.rs:71-79 (used by terminal.rs:255-258, terminal.rs:787, rest_handlers.rs:158-163, platform.rs:59, screener.rs:68, arbitrage.rs:68, polymarket.rs:55) | CWE-287 / CWE-613 token scope confusion, STRIDE S+E | `validate_token` checks signature and `exp` but not `sub`, while the trade token (`sub:"trade"`, 4 h, `terminal.rs:233-239`) is signed with the same `JWT_SECRET`. The dashboard->trade direction is blocked (`valid_trade_token` checks `sub`, `terminal.rs:243-246`), but trade->dashboard is not: a trade token is accepted as the dashboard session JWT by every service (terminal, bot API incl. `/api/control/*`, platform, screener, arbitrage, pm). Exploit: whoever obtains a trade token (it sits in `sessionStorage` and in every order JSON body) holds a full dashboard session for 4 h instead of the 1 h the spec (S-04) allows, and keeps it after the owner's JWT expires or after "lock trading". Fix: in `validate_token` require `claims.sub == JWT_SUBJECT` (and ideally add distinct `aud` values `dashboard` / `tm-trade` and set `Validation::set_audience`); add a test that a trade token gets 401 on `/api/tm/account` and `/api/control/pause`.

S-02 | P1 | crates/dashboard_api/src/rest_handlers.rs:186-203 vs crates/dashboard_api/src/terminal.rs:640-651 | CWE-307 brute force + CWE-204 response oracle, STRIDE S+E | The terminal throttles wrong PINs (5/min, in-process), but the same `CONTROL_PIN` (same env in every compose service) is checked unthrottled by the bot API `POST /api/control/{action}`. The PIN is checked before the action is matched, so `POST /api/control/<anything-unknown>` answers `200 {"message":"Incorrect PIN"}` for a wrong PIN and `404` for the right one, with no side effect. Exploit: with any valid JWT (or a trade token, S-01), an attacker on the host enumerates the 6-digit PIN space against `127.0.0.1:8080` (1e6 local requests, minutes to hours), then unlocks the terminal and can also `kill` / `clear-kill` the MM bot; the terminal's 5/min throttle never fires. Fix: one shared PIN attempt limiter (per process at minimum, and on every endpoint that calls `pin_matches`, incl. `/api/control/*`), validate the action before the PIN and return the same status for wrong PIN / unknown action; optionally persist the failure window in Redis so the limit holds across the services sharing the PIN.

S-03 | P2 | dashboard/lib/tmApi.ts:561-565, crates/dashboard_api/src/terminal.rs:233-246 | CWE-613 insufficient session expiration, STRIDE S | Re-locking (`lockTrading()`, F2-14 lock screen, 403 handler at tmApi.ts:388-395) only deletes the token from `sessionStorage`; the server has no revocation, so a copied trade token keeps placing paper orders for up to 4 h after the owner locked. Exploit: someone with brief access to the unlocked browser copies the token; locking the screen does not stop it. Fix: add a server-side lock (`POST /api/tm/lock` that bumps a per-process token generation / `iat` floor checked in `valid_trade_token`), and call it from `lockTrading()`; consider a shorter default `trade_token_hours`.

S-04 | P2 | crates/bot_core/src/platform/terminal/engine.rs:192-217 (route terminal.rs:618-627) | CWE-770 allocation without limits, STRIDE D | `POST /api/tm/watch` opens a public WS subscription plus a deep-book REST snapshot loop for any known symbol, with no cap on concurrent feeds (idle ones drop only after 5 min). Exploit: an authenticated client (or a UI bug looping over the instrument list) watches all ~500 USD-M symbols, burning Binance REST weight for the host IP; a 418/429 IP ban then also starves the recorder and other services that share the IP. Fix: cap concurrent watched symbols (e.g. 20) and reject beyond it; rate-limit new watches.

P0: 0. P1: 2. P2: 2.

### Hardening notes (not findings)
- `check_note` (terminal.rs:173) accepts `http://localhost...` / `http://127.0.0.1...` by prefix, so `http://localhost.evil.tld` or `http://localhost@evil.tld` are stored. Not exploitable today because the UI links only `https://` (page.tsx:136); parse the URL and compare the host if the UI ever links http.
- CSV formula guard (journal.ts:101) neutralizes `= + - @` but not a leading TAB or CR (OWASP list). Data is the owner's own notes, so low value; add `\t\r` to the class.
- `run_journal` (terminal.rs:488-497) has no timeout, unlike `run_flow`; `JournalOp::List` runs up to 500 sequential `pf_trades` min/max queries (journal.rs:394-395), and `load_fills` has no row limit. JWT-gated, single user: add a timeout and batch the range query.
- The WS JWT travels in the query string (`/ws?token=`); no access-log layer exists today, keep it that way or move to a first-message auth.
- Write-ahead insert happens before the risk gate, so refused orders also create `tm_orders` rows (bounded by JWT + trade token + 10/s gate after insert). Fine for paper.

### Dropped candidates
- Dashboard JWT used as trade token: blocked, `valid_trade_token` checks `sub` and the test `trade_tokens_are_scoped` covers it.
- `alg:none` / alg confusion: `Validation::default()` pins HS256.
- SQL injection in layouts / symbol settings / journal: all values bound; `format!` only adds a constant column list.
- Stored XSS via journal / layout text: React escapes text; no raw HTML sink in `dashboard/`.
- `javascript:` snapshot URL: rejected by the server and not linked by the UI.
- Bypassing the daily-loss lock with `reduce_only: true` and a large qty: the paper engine clamps reduce-only to the open position.
- Negative qty treated as "reducing" by the gate: rejected by `paper.rs:226` right after.
- CSRF / DNS rebinding on :8086: Bearer header auth + Host and Origin allowlists; port bound to 127.0.0.1.
- Large-body DoS on layouts: 64 KiB body cap + axum 2 MB default + layout count cap.
- Paper-only bypass: no signed endpoint, key handling or live execution in the terminal binary.

### Trap-worthy for known-traps.md
- "Two JWT kinds signed with one secret": the generic validator must check `sub` / `aud`, otherwise the narrower token silently becomes a general session (and often a longer-lived one).
- "PIN throttle on one endpoint only": a second factor shared across services needs one limiter on every endpoint that checks it, and check-order must not leak a correct-PIN oracle (validate the action before the secret).

Read: crates/dashboard_api/src/terminal.rs, crates/dashboard_api/src/auth.rs, crates/dashboard_api/src/lib.rs, crates/dashboard_api/src/rest_handlers.rs, crates/bot_core/src/platform/terminal/{engine,account,risk,store,journal,klines}.rs, crates/bot_core/src/platform/exec/paper.rs, crates/bot_core/src/bin/terminal.rs, crates/bot_core/src/config.rs, dashboard/lib/tmApi.ts, dashboard/lib/journal.ts, dashboard/app/terminal/journal/page.tsx, docker-compose.yml, config/terminal.yaml, E:/Main/Dev/coding-brain/process/review.md
