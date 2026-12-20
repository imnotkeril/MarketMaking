"""Engine parity (F4-13g): H02 through the Rust replay (plug-in `brk`) and through the Python event engine, trade by trade.

    PYTHONPATH=research python research/lab/parity/compare_h02.py [--from T] [--to T] [--symbols A,B] [--sets 1,2]
        [--bin replay_lab_<commit>] [--result path] [--merge]

Same rules as `compare.py` (H04): windows cut at the holes of the recording, each piece cold with a warmup inside it in
BOTH engines, a recorded gap of the trades stream restarts the plug-in (and the setup per part), replay stamps mapped
from the runtime clock to `ts_local` with `pf_clock`, one replay per (set, instrument, piece) cached per binary, the same
tolerance (>= 95 % of entries matched within 1 s, no matched event entry better than 2 bps, net within one SE). Event side:
`lab.setups.h02` through `h02_setup` (exchange clock, kline level map from the piece prints, 24 h kline volume gate off).

Replay builds: Docker `f332-rust:1.96` with its own target volume `mm-f413g` (LAB_REPLAY_VOLUME). Writes
`research/lab/parity/result_h02.json`; `--merge` folds that record into `result.json` as `{"hypotheses": {"H04@v1": ..,
"H02@v1": ..}}`, the form `eval.parity_record` reads per hypothesis id and version. Exit 0 only when parity passed.
"""
from __future__ import annotations

import argparse
import json
import os
import sys
from datetime import timedelta
from pathlib import Path

os.environ.setdefault("LAB_REPLAY_VOLUME", "mm-f413g")

import pandas as pd  # noqa: E402
import yaml  # noqa: E402

from lab.data import db  # noqa: E402
from lab.engine import replay_runner as rr  # noqa: E402
from lab.parity import compare as C  # noqa: E402
from lab.parity import h02_setup  # noqa: E402
from lab.setups import _perp as P  # noqa: E402
from lab.setups import h02 as setup_h02  # noqa: E402

HERE = Path(__file__).resolve().parent
LAB = HERE.parent
OUT = HERE / "out"
BASE = HERE / "brk-parity.yaml"
RESULT = HERE / "result_h02.json"
VENUE = C.VENUE
TIME_EXIT_MS = int(setup_h02.TIME_EXIT_S * 1000)


def spec_h02():
    return yaml.safe_load((LAB / "hypotheses" / "H02.yaml").read_text(encoding="utf-8"))


def grid_sets(spec):
    """The 8 registered sets in grid order (stop, target_r, consolidation_h), numbered from 1."""
    ax = spec["grid"]["axes"]
    return [{"stop": str(s), "target_r": float(r), "consolidation_h": int(h)}
            for s in ax["stop"]["values"] for r in ax["target_r"]["values"] for h in ax["consolidation_h"]["values"]]


def stop_frac(params, symbol):
    return setup_h02.STOP[params["stop"]]["big" if symbol in P.BIG else "alt"]


def instance_file(params, symbol, set_no, folder):
    base = yaml.safe_load(BASE.read_text(encoding="utf-8"))
    base["id"] = f"brk-{symbol.lower().removesuffix('usdt')}-s{set_no}"
    base["instruments"] = [f"{VENUE}:{symbol}:perp"]
    p = base["params"]
    p["stop_pct"] = f"{stop_frac(params, symbol) * 100:.4f}".rstrip("0").rstrip(".")
    p["target_r"] = str(params["target_r"]).removesuffix(".0")
    p["consolidation_h"] = int(params["consolidation_h"])
    p["max_notional_usd"] = str(int(P.CAP_USD["big" if symbol in P.BIG else "alt"]))
    folder.mkdir(parents=True, exist_ok=True)
    path = folder / f"{base['id']}.yaml"
    path.write_text(yaml.safe_dump(base, sort_keys=False), encoding="utf-8")
    return path


def event_params(params):
    return {"stop": params["stop"], "target_r": params["target_r"], "consolidation_h": params["consolidation_h"]}


def _norm(trades):
    """The replay cannot tell a no-impulse exit from a stop (both taker): count them as one kind."""
    for t in trades:
        if t["exit_reason"] == "no_impulse":
            t["exit_reason"] = "stop"
    return trades


def record(per_set, **meta):
    statuses = [v["status"] for v in per_set.values()]
    status = "failed" if "failed" in statuses else ("inconclusive" if "inconclusive" in statuses else "passed")
    return {"status": status, "task": "F4-13g", "hypothesis": "H02 v1", **meta, "sets": per_set}


def merge(path_h02: Path, path_all: Path):
    """Folds the H02 record into result.json (`hypotheses` map); a single H04 record there becomes its entry."""
    all_ = json.loads(path_all.read_text(encoding="utf-8")) if path_all.exists() else {}
    if "hypotheses" not in all_:
        all_ = {"hypotheses": {f"{all_['hypothesis'].split()[0]}@v{all_['hypothesis'].split()[1].lstrip('vV')}": all_}} if all_.get("hypothesis") else {"hypotheses": {}}
    all_["hypotheses"]["H02@v1"] = json.loads(path_h02.read_text(encoding="utf-8"))
    path_all.write_text(json.dumps(all_, indent=2, default=str) + "\n", encoding="utf-8")


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--from", dest="start")
    ap.add_argument("--to", dest="end")
    ap.add_argument("--symbols", help="comma list (default: the 10 of H02)")
    ap.add_argument("--sets", default="1", help="grid set numbers, 1-based in grid order (default 1 = tight, 2 R, 1 h)")
    ap.add_argument("--warmup-mins", type=int, default=180)
    ap.add_argument("--workers", type=int, default=1, help="replay containers at a time (default 1)")
    ap.add_argument("--no-build", action="store_true")
    ap.add_argument("--result", default=str(RESULT))
    ap.add_argument("--bin", help="built replay binary replay_lab_<commit12> to reuse (crates/ unchanged since)")
    ap.add_argument("--merge", action="store_true", help="fold the record into parity/result.json")
    a = ap.parse_args(argv)

    spec = spec_h02()
    start = pd.Timestamp(a.start) if a.start else pd.Timestamp(spec["data_spec"]["from"])
    end = pd.Timestamp(a.end) if a.end else pd.Timestamp.now(tz="UTC").floor("D")
    symbols = a.symbols.split(",") if a.symbols else list(spec["data_spec"]["instruments"])
    sets = grid_sets(spec)
    chosen = [(int(n), sets[int(n) - 1]) for n in a.sets.split(",")]

    conn = db.connect()
    pieces, skipped = rr.pieces((start, end), conn=conn, venue=VENUE, warmup=a.warmup_mins)
    print(f"window {C._iso(start)} .. {C._iso(end)}: {len(pieces)} pieces, {len(skipped)} skipped", flush=True)
    bin_name, commit = C.given_binary(a.bin) if a.bin else rr.binary(C.REPO, build=not a.no_build)
    print(f"replay binary {bin_name}", flush=True)

    jobs = []
    for n, params in chosen:
        for sym in symbols:
            for k, (p_from, p_to, wu) in enumerate(pieces):
                folder = OUT / "replay_h02" / f"{commit[:12]}/s{n}" / sym
                inst = instance_file(params, sym, n, folder)
                jobs.append(((n, sym, k), inst, p_from, p_to, wu, C.piece_dir(folder, k, p_from, p_to)))
    outs = C.run_replays(jobs, bin_name, workers=a.workers)
    clock = C.load_clock(conn, start, end)

    per_set = {}
    for n, params in chosen:
        ev_all, rp_all, counters = [], [], {}
        for sym in symbols:
            for k, (p_from, p_to, wu) in enumerate(pieces):
                _, fills, _ = rr.read_outputs(outs[(n, sym, k)])
                rp = C.replay_trades(fills.sort_values("ts", kind="stable"), TIME_EXIT_MS)
                p_start = pd.Timestamp(p_from) - timedelta(minutes=wu)
                et, cnt, nsig = C.event_trades(conn, sym, p_start, pd.Timestamp(p_from), pd.Timestamp(p_to), event_params(params),
                                               clock=clock, sig_fn=h02_setup.signals)
                for t in rp:
                    t.update(symbol=sym, piece=k)
                for t in et:
                    t.update(symbol=sym, piece=k)
                rp_all += rp
                ev_all += _norm(et)
                c = counters.setdefault(sym, {"signals": 0, "skipped_busy": 0, "skipped_stale": 0})
                c["signals"] += nsig
                c["skipped_busy"] += cnt["skipped_busy"]
                c["skipped_stale"] += cnt["skipped_stale"]
                print(f"set {n} {sym} piece {k}: event {len(et)} trades, replay {len(rp)}", flush=True)
        res = C.compare(ev_all, rp_all)
        res["params"] = params
        res["event_counters"] = counters
        res["per_instrument"] = {s: {"event": sum(t["symbol"] == s for t in ev_all),
                                     "replay": sum(t["symbol"] == s for t in rp_all)} for s in symbols}
        per_set[str(n)] = res
        tdir = OUT / "trades"
        tdir.mkdir(parents=True, exist_ok=True)
        pd.DataFrame(ev_all).to_csv(tdir / f"event_h02_s{n}.csv", index=False)
        pd.DataFrame(rp_all).to_csv(tdir / f"replay_h02_s{n}.csv", index=False)

    result = record(
        per_set,
        engines={"event": "research/lab/engine/event.py", "replay": f"brk plug-in, replay --source pf, {bin_name}"},
        setup="research/lab/setups/h02.py (F4-11) via research/lab/parity/h02_setup.py (exchange clock, piece prints only, "
              "level klines from the same prints as brk, 24 h kline volume gate off)",
        commit=commit,
        window={"from": C._iso(start), "to": C._iso(end), "warmup_mins": a.warmup_mins,
                "pieces": [{"from": C._iso(f), "to": C._iso(t)} for f, t, _ in pieces], "skipped": skipped},
        symbols=symbols,
        tolerance={"matched_share_min": C.MIN_MATCH, "match_s": C.MATCH_S, "entry_px_bps": C.PRICE_BPS,
                   "total_net": "event - replay <= 1 SE of the replay total", "min_trades": C.MIN_TRADES,
                   "worse_in_event": "allowed"},
        created_at=C._iso(pd.Timestamp.now(tz="UTC")))
    Path(a.result).write_text(json.dumps(result, indent=2, default=str) + "\n", encoding="utf-8")
    for n, v in per_set.items():
        print(f"set {n}: {v['status']} | event {v['trades_event']} replay {v['trades_replay']} matched {v['matched']}"
              f" ({v['matched_share']}) | px better>2bps {v['entry_px_diff_bps']['event_better_gt_2bps']}"
              f" | net event {v['total_net_usd']['event']:.2f} replay {v['total_net_usd']['replay']:.2f}"
              f" se {v['total_net_usd']['se_replay']}", flush=True)
    print(f"parity {result['status']} -> {a.result}")
    if a.merge:
        merge(Path(a.result), C.RESULT)
    return 0 if result["status"] == "passed" else 1


if __name__ == "__main__":
    sys.exit(main())
