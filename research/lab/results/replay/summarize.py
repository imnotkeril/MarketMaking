"""F4-12: per-set totals from lab_runs (LAB_DSN): P&L / notional over all days and over the eval's OOS test days (12-11 onward
for H05; see each md). Usage: PYTHONPATH=research python summarize.py H05"""
import sys, os, psycopg2, json
h = sys.argv[1]; first_oos = sys.argv[2] if len(sys.argv) > 2 else "2026-12-11"
c = psycopg2.connect(os.environ["LAB_DSN"]); cur = c.cursor()
cur.execute("""SELECT params::text, window_start::date, status, metrics FROM lab_runs WHERE hypothesis_id=%s ORDER BY 1,2""", (h,))
agg = {}
for p, d, st, m in cur.fetchall():
    if st != "ok": continue
    a = agg.setdefault(p, {"all": [0, 0, 0, 0, 0], "oos": [0, 0, 0, 0, 0]})
    for k in ("all", "oos") if str(d) >= first_oos else ("all",):
        v = a[k]; v[0] += m["pnl_usd"]; v[1] += m["notional_usd"]; v[2] += m["fills"]; v[3] += m["trades"]; v[4] += m.get("fees_usd", 0)
for p, a in agg.items():
    row = " | ".join(f"{k}: pnl {v[0]:+.1f} usd, notional {v[1]:.0f}, {v[0]/v[1]*1e4 if v[1] else 0:+.2f} bps, fills {v[2]}, trips {v[3]}, fees {v[4]:.1f}" for k, v in a.items())
    print(p, "::", row)
