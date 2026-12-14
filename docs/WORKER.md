# Worker session - common rules (used by every brief of the orchestrator)

1. Read `CLAUDE.md`, the last 12 lines of `docs/STATE.md`, your task in `docs/plan.md` (grep the id, read only that section), run
   `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task <id>`, and the handover notes named in your brief. They live in
   `C:/Users/kykyl/AppData/Roaming/Claude/side-session-notes/local_220e228c-170f-43d8-8450-eace6407cb2d/`.
2. Context: a session starts at about 80k. Use grep and line ranges, never whole large files; keep command output short. Start writing
   code before 150k. Check `get_usage` at step boundaries. From 300k: write a handover note there, commit, report "HANDOFF". Never above 350k.
3. Done = the task's `check:` passes, `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` pass; real output in
   the report. Commit in small steps on your own branch, staged by explicit path.
4. Worktree sessions: stay in your worktree, touch only `owns` and what the brief adds, do not edit `docs/plan.md` / `docs/STATE.md`, do not
   merge into develop. Put the proposed tick and STATE line in the report. A change needed in somebody else's file goes into the report.
5. Build: host `cargo` is broken. `rust:1-bookworm`, checkout mounted, the target volume named in the brief (yours alone), registry volume
   `mm-cargo-reg`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, `-j 3`, `--memory 6g`. Drive D: below 25 GB free: stop building, report.
6. Bans: paper only (no `execution.mode: live`, no exchange keys, no live venue calls, gates G0-G11; public market data is fine). No push, PR,
   deploy, spending or outbound messages. Never commit or print secrets. Never delete data. Never enter the PIN for `bot`. Do not restart or
   rebuild `platform`, `bot`, `bot-btc`, do not stop `mm-record-recorder-1` or containers of other sessions. The live database is read-only
   for you unless the brief says otherwise. Speed work is never dropped because one test showed no gain.
7. Report at most 15 lines: branch, commits, check output, problems, what the next worker must know, proposed tick and STATE line.

Build image: use the local image `f332-rust:1.96` (Rust 1.96.0 with clippy inside) and `cargo --offline` instead of `rust:1-bookworm`, which downloads the toolchain in every new container (20+ minutes on a slow link). Only a change of dependencies needs the network.
