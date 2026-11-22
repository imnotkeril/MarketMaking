# Security Policy

## Scope
MM Bot runs in **paper mode only**: it reads public market data from Binance, Coinbase and Kraken and places simulated orders. It holds no exchange keys and moves no money. Live order code exists behind the non-default `live` Cargo feature, is not validated, and must not be enabled (see `docs/ROLLOUT.md`).

The attack surface is the dashboard and control API: JWT login, a PIN gate on PAUSE / UNPAUSE / KILL / Clear kill, and the TimescaleDB / Redis / Grafana ports.

## Reporting a vulnerability
Please do not open a public issue. Use GitHub private reporting: **Security -> Report a vulnerability** at https://github.com/imnotkeril/MarketMaking/security/advisories/new.
Include the affected file or endpoint, steps to reproduce and the impact. Maintained on a best-effort basis.

## Supported versions
Only the latest commit on `develop`.

## Hardening notes
- Set `JWT_SECRET`, `CONTROL_PIN`, `AUTH_PASSWORD_HASH`, `POSTGRES_PASSWORD`, `REDIS_PASSWORD` and `GRAFANA_PASSWORD` in `.env`; Compose refuses to start without the infra passwords, and the bot refuses to boot with a weak secret or PIN.
- `MM_DEV_INSECURE=1` relaxes that check for local paper development only and is rejected with `execution.mode: live`. Remove it before anyone else can reach the stack.
- All host ports are published on `127.0.0.1` only; keep them that way.
- Never commit `.env` files; only `.env.example` (names, no values) is tracked.
- Details: `docs/RUNBOOK.md` (secret rotation) and `docs/RELEASE.md` (secrets scan evidence).
