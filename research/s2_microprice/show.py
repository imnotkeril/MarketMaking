"""Print results.json compactly."""
import json
from pathlib import Path

r = json.loads((Path(__file__).parent / "results.json").read_text())
for s, R in r.items():
    print(s, {k: v for k, v in R.items() if k not in ("ic", "fit", "decile_test_5s")})
    for k, v in R["ic"].items():
        print(k, round(v["spearman"], 4), round(v["pearson"], 4))
    print(json.dumps(R["fit"], indent=0))
    print(R["decile_test_5s"])
