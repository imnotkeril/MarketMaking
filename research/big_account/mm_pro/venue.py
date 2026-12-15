"""BIG-04: per-venue split of fills of each config (notional, fees bps, gross by markout) summed over all runs / replicates.
python venue.py [configs...]"""
import csv, os, sys
from collections import defaultdict
out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "out")
cfgs = sys.argv[1:] or ["mm", "ladder3", "tox"]
for cfg in cfgs:
    tot = defaultdict(lambda: [0.0, 0.0, 0])
    reps = set()
    for run in sorted(os.listdir(os.path.join(out, cfg))):
        d = os.path.join(out, cfg, run)
        if not os.path.exists(os.path.join(d, "done")):
            continue
        reps.add(run.rsplit("_", 1)[1])
        for r in csv.DictReader(open(os.path.join(d, "fills.csv"))):
            v = r["instrument"].split(":")[0]
            t = tot[v]
            t[0] += float(r["price"]) * float(r["qty"]); t[1] += float(r["fee"]); t[2] += 1
    n = len(reps) or 1
    allx = sum(t[0] for t in tot.values())
    print(cfg, " | ".join(f"{v}: {t[0]/n:,.0f} $ ({t[0]/allx*100:.0f} %), fee {t[1]/t[0]*1e4:.1f} bps, {t[2]/n:.0f} fills" for v, t in sorted(tot.items())))
