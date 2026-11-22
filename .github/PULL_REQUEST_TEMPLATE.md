## What and why

## Checks
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass
- [ ] `cd dashboard && npx tsc --noEmit && npx next lint && npm run build` pass
- [ ] Tests added or updated for behaviour changes
- [ ] `serializers.rs` and `dashboard/types/index.ts` still in sync (if the WS contract changed)
- [ ] Docs / README / RUNBOOK updated if behaviour changed
- [ ] Paper only: no exchange keys, no `execution.mode: live`
- [ ] No secrets, `.env*` files or database files committed
