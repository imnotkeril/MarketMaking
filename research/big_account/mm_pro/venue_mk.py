"""BIG-04: per-venue markout (5 s, notional-weighted, + = good) and markout minus fee, per config. python venue_mk.py cfg..."""
import csv, os, sys
from collections import defaultdict
out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "out")
for cfg in sys.argv[1:]:
    t = defaultdict(lambda: [0.0, 0.0, 0.0])  # notional, markout*notional, fee
    reps = set()
    for run in sorted(os.listdir(os.path.join(out, cfg))):
        d = os.path.join(out, cfg, run)
        if not os.path.exists(os.path.join(d, "done")):
            continue
        reps.add(run.rsplit("_", 1)[1])
        for r in csv.DictReader(open(os.path.join(d, "markouts.csv"))):
            if float(r["horizon_s"]) != 5 or r["markout_bps"] in ("", "NaN"):
                continue
            v = r["instrument"].split(":")[0]; w = float(r["price"]) * float(r["qty"])
            t[v][0] += w; t[v][1] += w * float(r["markout_bps"])
    n = len(reps)
    print(cfg, " | ".join(f"{v}: mk {x[1]/x[0]:+.2f} bps on {x[0]/n:,.0f} $ = {x[1]/1e4/n:+,.0f} $" for v, x in sorted(t.items())))
