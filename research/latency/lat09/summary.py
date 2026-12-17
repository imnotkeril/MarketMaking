"""LAT-09: per mode and segment, the median over windows of the host's p50 / p99 (us), and the steps measured.

Only full report windows count (>= MIN_STEPS steps); the short window at the stop is left out."""
MIN_STEPS = 100
import json
import statistics
import sys
from collections import defaultdict

rows = defaultdict(list)
for path in sys.argv[1:]:
    with open(path, encoding="utf-8") as f:
        for line in f:
            r = json.loads(line.split(" ", 1)[1])
            if r["report"]["steps"] >= MIN_STEPS:
                rows[(r["mode"], r["gap_ms"])].append(r["report"])

print("| mode | gap ms | windows | steps | segment | p50 us (runs) | p99 us (runs) |")
print("|---|---|---|---|---|---|---|")
for (mode, gap), reps in sorted(rows.items()):
    steps = sum(r["steps"] for r in reps)
    for seg in ("queue", "decide", "send", "total"):
        p50 = [r[seg]["p50"] for r in reps]
        p99 = [r[seg]["p99"] for r in reps]
        fmt = lambda v: f"{statistics.median(v):.0f} ({min(v)}-{max(v)})"
        print(f"| {mode} | {gap} | {len(reps)} | {steps} | {seg} | {fmt(p50)} | {fmt(p99)} |")
