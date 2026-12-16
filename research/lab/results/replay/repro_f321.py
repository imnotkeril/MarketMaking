"""F4-12 check: the F3-21 parameter set of H05 / H06 / H07 on the F3-21 segments (research/f3_plugins/segments.txt), through
the lab replay runner, one instrument as F3-21 ran it. Prints P&L, notional and bps next to the F3-21 numbers. No lab_runs row.
usage: PYTHONPATH=research python research/lab/results/replay/repro_f321.py [H05 H06 H07]"""
import copy
import json
import sys
from pathlib import Path

from lab import registry
from lab.data.db import connect
from lab.engine import replay_runner as rr

REPO = Path(__file__).resolve().parents[4]
segs = [ln.split() for ln in (REPO / "research/f3_plugins/segments.txt").read_text().splitlines() if ln and not ln.startswith("#")]
SEGS = [(a, b) for _, a, b in segs]
WINDOW = (SEGS[0][0], SEGS[-1][1])
ONLY = {"H05": ["SOLUSDT"], "H06": ["BTCUSDT"], "H07": None}  # F3-21 ran grid on SOL, cvd on BTC, pairs as committed
conn = connect()
out_root = REPO / "research/f3_plugins/out/f412repro"
for hid in (sys.argv[1:] or ["H05", "H06", "H07"]):
    s = copy.deepcopy(registry.load_spec(registry.HYPOTHESES_DIR / f"{hid}.yaml"))
    if ONLY[hid]:
        s["data_spec"]["instruments"] = ONLY[hid]
    params = s["grid"]["f3_21_set"]
    out = rr.run(s, params, window=WINDOW, fold=0, conn=conn, segments=SEGS, out_dir=out_root, jobs=3)
    m = out["metrics"]
    print(hid, out["status"], json.dumps({k: m.get(k) for k in ("trades", "fills", "maker_fills", "pnl_usd", "fees_usd", "funding_usd", "notional_usd")}), flush=True)
    if m.get("notional_usd"):
        print(f"   net bps of notional (pnl/notional) = {m['pnl_usd'] / m['notional_usd'] * 1e4:.2f}; digest {out['digest'][:16]}", flush=True)
