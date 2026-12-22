# OPS-07: keep Docker and the recorders alive on the owner's PC

Docker Desktop stopped on 12-17, 12-18, 12-20, 12-21, 12-22. While the engine is down nothing records (data gaps). The compose
files already carry `restart: unless-stopped`, which only helps **once the engine runs again**. Three things bring the engine back
without you; do them once, in this order. Nothing here is installed by the repo: these are owner steps.

## Why the recorders did not come back (findings, 12-22)

- `record-mexc` (main `docker-compose.yml`, profile `mexc`), `mm-record-perps` (`research/lab/record/docker-compose.yml`) and
  `mm-record-recorder-1` (`research/latency/record/docker-compose.yml`) all have `restart: unless-stopped`, in the files and in the
  live containers (`docker inspect`: RestartPolicy `unless-stopped`, RestartCount 0). No `docker run` containers, no project mismatch.
- On 12-22 all of them (and the main stack) started in the same second (02:40:14 UTC) = when the engine came up. So the policy works.
  The gap is the time the **engine itself was down**: nobody (no sign-in autostart) started Docker Desktop until you opened it.
- Caveat of `unless-stopped`: a container you stopped by hand (`docker stop`, `docker compose stop`) stays down even after the
  engine restarts. `docker compose down` + `up` is not needed; use `docker start <name>`.
- The three recorders live in three compose projects (`marketmaking`, `mm-record-perps`, `mm-record`); each has its own policy.
  The old `mm-ab-*`, `mm-arb-*`, `apex_*` etc. are `unless-stopped` too but exited by themselves; they are not in scope.

## 1. Docker Desktop starts when you sign in

Docker Desktop > Settings (gear) > General > tick **Start Docker Desktop when you sign in to your computer**. Apply. Optional: tick
"Open Docker Desktop dashboard at startup" off, so it starts quietly. Windows must sign in to your account after a reboot
(or set automatic sign-in yourself; the repo does not touch it).

## 2. The PC does not sleep

Settings > System > Power & battery > Screen and sleep: **Sleep** = Never ("When plugged in, put my device to sleep after").
Screen may turn off. A sleeping PC drops the websockets of every recorder and leaves the same gap. Also: Windows Update restarts
(Settings > Windows Update > Advanced options > Active hours) can reboot the PC at night; with step 1 the engine returns after sign-in.

## 3. (Optional) recover.ps1 every 15 minutes

`scripts/ops/recover.ps1` fixes what steps 1-2 cannot (Docker Desktop crashed or was quit, a recorder stopped):

- engine down: starts `C:\Program Files\Docker\Docker\Docker Desktop.exe`, waits up to 300 s for the engine;
- starts stopped `mm-record-perps` and `mm-record-recorder-1` (`docker start`);
- starts stopped containers of project `marketmaking` with `docker compose start` (never `up`, `create`, `--build`, `--force-recreate`),
  so `platform`, `bot`, `bot-btc` are never rebuilt or recreated; the profile service `record-mexc` is included (`--profile mexc`);
- prints table freshness (`max(ts)` and age in seconds per recorded table) and container states. No env value is printed.

Idempotent: with everything running it only prints the report. Try it any time without effect:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\ops\recover.ps1 -WhatIf
```

Note: it starts every stopped container of the stack and of the two recorders, including one you stopped on purpose; do not
schedule it while you keep something stopped on purpose. The compose start needs `.env` in the repo root (the script runs from the repo checkout; falls back to
`docker start` by name if compose fails).

Task Scheduler entry (create it yourself; the repo installs nothing). Open **Task Scheduler** > Create Task:

- General: name `MM recover`, "Run only when user is logged on", NOT "Run with highest privileges".
- Triggers: New > Begin the task **At log on** (your user), tick Repeat task every **15 minutes** for a duration of **Indefinitely**.
- Actions: Start a program: `powershell.exe`, arguments
  `-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "E:\Main\Dev\Projects\Trading Systems\MarketMaking\scripts\ops\recover.ps1"`,
  Start in: `E:\Main\Dev\Projects\Trading Systems\MarketMaking`.
- Conditions: untick "Start the task only if the computer is on AC power" if it is a laptop.
- Settings: "If the task is already running, do not start a new instance".

Remove it: Task Scheduler > right click `MM recover` > Delete.

## Recreate once for the restart policy

If a recorder container was created before `restart: unless-stopped` reached its compose file, recreate it once from its folder:
`docker compose up -d` in `research/lab/record` and in `research/latency/record`, and `docker compose --profile mexc up -d record-mexc`
in the repo root. As of 12-22 all three already show `unless-stopped`, so this is only needed if `docker inspect <name>
--format '{{.HostConfig.RestartPolicy.Name}}'` prints `no`. Never recreate `platform`, `bot`, `bot-btc` for this.
