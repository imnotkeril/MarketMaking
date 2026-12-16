# F3-25 security review - strategy host and its API

## Scope

`bin/strategy_host.rs` (start, secrets, execution mode), `dashboard_api/src/strategies.rs` (routes, JWT, PIN), `dashboard_api/src/auth.rs`
(token, PIN compare, throttle), `platform/runtime/control.rs` (commands), `platform/runtime/kill.rs` (who may clear a kill),
`platform/exec/paper.rs` (any live path). Develop at 9cb58f1. Read-only: no request sent to any API, no secret read or printed,
no container touched. Every finding was read in the code at the line given.

## Findings

Severity: P0 exploitable now, P1 serious, P2 risk, P3 hardening / note.

### Status (F3-26, 2026-12-16)

| Finding | Severity | Status | Evidence / reason |
|---|---|---|---|
| S-01 | P3 | deferred | A shared throttle (DB row or Redis key) or a longer PIN is the owner's choice; both hosts stay on 127.0.0.1 behind the Host / Origin guard. |
| S-02 | P3 | accepted (by design) | Kills without the PIN, everything that resumes trading with it. |
| S-03 | P3 | deferred | A role per service and a non-root `USER` need a migration and new images of every service: an ops task with a rollout (F3-26 has none). |
| S-04 | P2 | fixed in the source | `Cargo.lock` serde_json 1.0.154 -> 1.0.157, floor `1.0.157` in `Cargo.toml`; yanked serde / serde_core / serde_derive 1.0.229 -> 1.0.230 and pin-project-lite 0.2.18 -> 0.2.19 (the warnings of pass 2 are "yanked"). `cargo audit` 0.23.0: 5 vulnerabilities -> 2. The 2 left (libsqlite3-sys RUSTSEC-2026-0459, rsa RUSTSEC-2023-0071) are not built: `cargo tree -i` prints nothing for them, `sqlx-sqlite` or `sqlx-mysql`; they sit in the lock file only through sqlx's optional features, so trimming features cannot drop them. chrono unmaintained (RUSTSEC-2026-0543): no fix upstream. The running `strategy-host` and `dashboard` images keep 1.0.154 until their next rebuild (no rollout here). |

S-01 | P3 (hardening) | crates/dashboard_api/src/auth.rs:102-135 + crates/bot_core/src/bin/strategy_host.rs:542 | The wrong-PIN throttle
(5 per rolling minute) is a `static` of one process. `strategy_host` (:8087) and the main API (:8080) are separate processes that read
the same `CONTROL_PIN`, so a holder of a login token gets 5 wrong tries a minute on each, at least 10 a minute together, and every
further process that links `auth::check_pin_throttled` adds 5 more. A 6-digit PIN then falls in about 35 days on average instead of
70; the premise in `auth.rs:113-116` ("cannot be brute-forced") is weaker than it reads. No defect while the hosts are on 127.0.0.1
behind the Host / Origin guard (`strategies.rs:256-261`). Fix options: a shared counter (DB row or Redis key), or a longer PIN.

S-02 | P3 (note, by design) | crates/dashboard_api/src/strategies.rs:9-19, 264-271, 414-421 | Any valid login JWT of :8080 may
`stop` and `kill` every instance and `kill_all` without the PIN; tokens carry no audience or scope beyond `sub == JWT_SUBJECT`
(`auth.rs:73-82`). This is the safe direction (kills only stop trading) and matches the plan; listed so the scope is written down.
Everything that resumes trading (`start`, `clear_kill`, `clear_kill_all`, `lifecycle`) needs the PIN (`strategies.rs:414-421`,
`strategies.rs:450-457`), and the PIN is checked before the instance is looked up (`strategies.rs:412-424`), so an unknown id does
not leak whether the PIN was right.

S-03 | P3 (hardening, pass 2) | docker-compose.yml:280 + Dockerfile.bot:24-52 | The strategy host connects as `POSTGRES_USER`, the role
the TimescaleDB image creates, and that role is a superuser (checked read-only: `rolsuper = t` for the session user). Every service
shares it. The bot image's runtime stage has no `USER`, so the process runs as root, and no service sets `read_only`, `cap_drop` or
`no-new-privileges`. No defect while everything is local and on 127.0.0.1, but a bug that runs SQL or code in the host reaches the
whole database and the container as root. Fix: a role per service with rights on its own tables (`st_*`, `tm_*`), a non-root `USER`.

S-04 | P2 (dependency, exploit not tried, pass 2) | Cargo.lock:2519 (serde_json 1.0.154) | `cargo audit` 0.23.0 over the lock file (410
crates) reports 5 vulnerabilities. Three are in serde_json 1.0.154: RUSTSEC-2026-0650 (parsing a `Value` from untrusted input can
overflow the stack; fixed in >= 1.0.157), RUSTSEC-2026-0649 (`RawValue` built from a map skips validation; >= 1.0.157) and
RUSTSEC-2026-0659 (bool map key gives a non-UTF-8 error; >= 1.0.156). serde_json parses request bodies of the strategy API
(`crates/dashboard_api/src/strategies.rs:373-374`), behind a login JWT and 127.0.0.1, so a stack overflow needs a logged-in caller.
Fix: `cargo update -p serde_json` to >= 1.0.157. The other two are P3 here: libsqlite3-sys 0.30.1 RUSTSEC-2026-0459 (pulled only by
`sqlx-sqlite`) and rsa 0.9.10 RUSTSEC-2023-0071 Marvin (pulled only by `sqlx-mysql`, no fix upstream); the project uses Postgres only,
so trimming sqlx features drops both. Warning: chrono 0.4.45 unmaintained (RUSTSEC-2026-0543, no fix). Further warnings (pin-project-lite
0.2.18, serde / serde_core / serde_derive 1.0.229) were listed but their titles not read.

## Checked and found sound

- No live path: `PaperExecution` is the only `impl Execution` (`platform/exec/paper.rs:794`); the host checks its secrets with
  `ExecutionMode::Paper` (`bin/strategy_host.rs:541-544`); no exchange key is read anywhere in the host.
- Secrets: `JWT_SECRET` and `CONTROL_PIN` come from the environment and are checked at start (`bin/strategy_host.rs:541-544`); the body
  parser drops serde's message because it could quote the PIN (`strategies.rs:373-374`).
- PIN compare is constant-time over equal lengths (`auth.rs:84-97`); wrong PINs are logged without the value (`strategies.rs:278`).
- Kill clearing: the enforcer clears an instance kill only when the desk no longer holds it (`platform/runtime/kill.rs:690-703`); the desk
  is cleared only by the PIN commands above. A restart keeps a stored kill (`platform/runtime/restore.rs:151-154`).
- Terminal trade tokens are refused by the strategy API (`strategies.rs:9`, `auth.rs:73-82`).

## Open items outside the F3 code (not findings of this diff)

- STATE "Security note (2026-12-15)": a prefix of `POSTGRES_PASSWORD` from the repo `.env` reached one worker's local transcript through
  the `rtk` wrapper rewriting a masking `sed`. Nothing left the machine. Rotation is the owner's call; tracked in docs/STATE.md.
- `GET /ws?token=` carries the JWT in the query string (`strategies.rs:17`). Pass 2: no request-logging layer in `dashboard_api` (no
  `TraceLayer`); the Host / Origin rejections log only `req.uri().path()` (`crates/dashboard_api/src/lib.rs:168`, `lib.rs:177`); the
  browser connects without a proxy. Not a finding while that holds; a proxy added later must not log query strings.

## Not covered

`terminal` binary and its PIN routes (F2, reviewed in F2-V02), `platform` binary, the dashboard front end. Pass 2 ran `cargo audit`
(S-04) and read compose: every published port binds 127.0.0.1 (`docker-compose.yml:17`, `:33`, `:64`, `:110`, `:144`, `:172`, `:200`,
`:229`, `:258`, `:291`, `:315`, `:333`, `:340`; `docker-compose.ab.yml:49-126`). No exploit of S-04 was tried.
