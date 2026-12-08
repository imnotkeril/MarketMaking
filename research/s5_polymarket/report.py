"""S5-R01: numbers for REPORT.md from the pm_* tables of one pm_bot paper run.

Usage: python research/s5_polymarket/report.py [run_id]   (default: latest run)
Reads TimescaleDB through `docker exec` (compose container), prints markdown tables.
"""

import subprocess
import sys

DB = ["docker", "exec", "marketmaking-timescaledb-1", "psql", "-U", "mm_bot", "-d", "mm_bot", "-At", "-F", "\t", "-c"]


def q(sql: str) -> list[list[str]]:
    out = subprocess.run(DB + [sql], capture_output=True, text=True, check=True).stdout
    return [line.split("\t") for line in out.splitlines() if line]


def table(header: list[str], rows: list[list[str]]) -> str:
    lines = ["| " + " | ".join(header) + " |", "|" + "|".join("---" for _ in header) + "|"]
    lines += ["| " + " | ".join(r) + " |" for r in rows]
    return "\n".join(lines)


def main() -> None:
    run = sys.argv[1] if len(sys.argv) > 1 else q("select run_id from pm_pnl order by ts desc limit 1")[0][0]
    t0, t1, hours = q(
        f"select min(ts), max(ts), round(extract(epoch from max(ts)-min(ts))::numeric/3600, 2) from pm_pnl where run_id='{run}'"
    )[0]
    print(f"run {run}: {t0} -> {t1} ({hours} h)\n")

    # Per market: pool, reward samples, share, rewards, fills, last P&L / inventory / worst case, prints seen.
    per = q(f"""
with last as (
  select distinct on (condition_id) condition_id, mid, inventory, cash, trade_pnl, rewards_usd, worst_loss
  from pm_pnl where run_id='{run}' order by condition_id, ts desc),
rw as (select condition_id, count(*) n, avg(share) sh, sum(usd) usd, count(*) filter (where share > 0) n_pos
       from pm_rewards where run_id='{run}' group by 1),
fl as (select condition_id, count(*) n, sum(size) filter (where side='bid') b, sum(size) filter (where side='ask') a,
              count(*) filter (where through) thr
       from pm_fills where run_id='{run}' group by 1),
pr as (select condition_id, count(*) n, sum(size) sz from pm_prints where ts between '{t0}' and '{t1}' group by 1),
mx as (select condition_id, max(worst_loss) wmax, max(abs(inventory)) imax from pm_pnl where run_id='{run}' group by 1)
select left(m.question, 48), round(m.rate_per_day::numeric, 0), coalesce(rw.n,0), coalesce(rw.n_pos,0),
       round(coalesce(rw.sh,0)::numeric*100, 1), round(coalesce(rw.usd,0)::numeric, 2),
       round(coalesce(rw.usd,0)::numeric * 24 / greatest({hours}, 0.01), 1),
       coalesce(pr.n,0), round(coalesce(pr.sz,0)::numeric, 0),
       coalesce(fl.n,0), round(coalesce(fl.b,0)::numeric,0), round(coalesce(fl.a,0)::numeric,0), coalesce(fl.thr,0),
       round(last.trade_pnl::numeric, 2), round(last.inventory::numeric, 0), round(coalesce(mx.wmax,0)::numeric, 0),
       round(last.mid::numeric*100, 1)
from last join pm_markets m using (condition_id)
left join rw using (condition_id) left join fl using (condition_id) left join pr using (condition_id) left join mx using (condition_id)
order by coalesce(rw.usd,0) desc""")
    print(table(["market", "pool $/d", "samples", "scored", "mean share %", "rewards $", "rewards $/d", "prints",
                 "print sh", "fills", "bought", "sold", "through", "trade P&L $", "inv YES", "max worst $", "mid c"], per))

    tot = q(f"""
with last as (select distinct on (condition_id) condition_id, trade_pnl, rewards_usd, worst_loss
              from pm_pnl where run_id='{run}' order by condition_id, ts desc)
select round(sum(rewards_usd)::numeric, 2), round(sum(trade_pnl)::numeric, 2),
       round(sum(rewards_usd + trade_pnl)::numeric, 2), round(sum(worst_loss)::numeric, 0),
       (select count(*) from pm_fills where run_id='{run}'),
       (select round(max(s)::numeric,0) from (select ts, sum(worst_loss) s from pm_pnl where run_id='{run}' group by ts) x)
from last""")[0]
    print(f"\ntotals: rewards ${tot[0]}, trade P&L ${tot[1]}, net ${tot[2]}, worst case now ${tot[3]}, "
          f"peak total worst case ${tot[5]}, fills {tot[4]}\n")

    # Markout of fills vs the mid 1 / 5 / 10 / 30 min later (per-minute marks), in $ for our side.
    mk = q(f"""
select h, count(*), round(sum(case when f.side='bid' then (p.mid - f.price) else (f.price - p.mid) end * f.size)::numeric, 2),
       round(avg(case when f.side='bid' then (p.mid - f.price) else (f.price - p.mid) end)::numeric * 100, 2)
from pm_fills f cross join (values (1),(5),(10),(30)) hz(h)
join lateral (select mid from pm_pnl p where p.run_id=f.run_id and p.condition_id=f.condition_id
              and p.ts >= f.ts + make_interval(mins => hz.h) and p.mid is not null order by p.ts limit 1) p on true
where f.run_id='{run}' group by h order by h""")
    print(table(["horizon min", "fills", "markout $", "mean c/share"], mk) if mk else "no fills -> no markouts")

    ev = q(f"select kind, count(*), count(distinct condition_id) from pm_risk_events where run_id='{run}' group by 1 order by 2 desc")
    print("\n" + table(["event", "count", "markets"], ev))
    det = q(f"""select to_char(e.ts, 'HH24:MI:SS'), e.kind, left(m.question, 40), left(e.detail, 70) from pm_risk_events e
                left join pm_markets m using (condition_id)
                where run_id='{run}' and kind in ('jump','print_burst') order by ts limit 25""")
    if det:
        print("\n" + table(["time", "kind", "market", "detail"], det))


if __name__ == "__main__":
    main()
