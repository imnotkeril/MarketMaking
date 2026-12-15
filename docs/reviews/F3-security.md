# F3-25 security review - strategy host and its API

## Scope

`bin/strategy_host.rs` (start, secrets, execution mode), `dashboard_api/src/strategies.rs` (routes, JWT, PIN), `dashboard_api/src/auth.rs`
(token, PIN compare, throttle), `platform/runtime/control.rs` (commands), `platform/runtime/kill.rs` (who may clear a kill),
`platform/exec/paper.rs` (any live path). Develop at 9cb58f1. Read-only: no request sent to any API, no secret read or printed,
no container touched. Every finding was read in the code at the line given.

## Findings

Severity: P0 exploitable now, P1 serious, P2 risk, P3 hardening / note.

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
- `GET /ws?token=` carries the JWT in the query string (`strategies.rs:17`). Whether any proxy or access log records it was not checked
  here (no logging layer read); listed as a question, not a finding.

## Not covered

`terminal` binary and its PIN routes (F2, reviewed in F2-V02), `platform` binary, the dashboard front end, dependency audit
(`cargo audit` not run), and container / compose hardening.
