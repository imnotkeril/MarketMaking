"""Engine parity (F4-13f): H03 through the Rust replay (plug-in `absorb`) and through the Python event engine, trade by trade.

    LAB_REPLAY_VOLUME=mm-f413f PYTHONPATH=research python research/lab/parity/compare_h03.py [--from T] [--to T]
        [--symbols A,B] [--sets 1,2] [--bin replay_lab_<commit>]

Same method, windows, matching and tolerance as `compare.py` (H04; plan F4-13), with `setups.h03` for the event side
(`h03_setup`: the replay's input, no history before a piece, a part per recorded trades gap) and `absorb-parity.yaml` for the
replay side. Grid sets are numbered as in H03.yaml (cluster_share x entry_mode x target_r, from 1) but only the MARKET entry
sets are run (1: 0.10 / r2, 3: 0.10 / r3, 5: 0.20 / r2, 7: 0.20 / r3): the limit entry is not ported to Rust, so
the record says so (`not_ported`) and the pass covers the market entry of H03 v1.

Pass rule (the one the orchestrator fixed for F4-13f): >= 90 % of entries matched within 1 s (same instrument and side), none
of the matched event entries better than the replay's by more than 2 bps, event total net minus replay total net within one
standard error of the replay total. Writes the record under `hypotheses["H03@v1"]` of `parity/result.json`
(other records are kept) and the trade lists under `parity/out/`. Exit 0 only when parity passed.
"""
from __future__ import annotations

import argparse
import json
import os
import sys
from datetime import timedelta
from pathlib import Path

os.environ.setdefault("LAB_REPLAY_VOLUME", "mm-f413f")

import pandas as pd  # noqa: E402
import yaml  # noqa: E402

from lab.data import db  # noqa: E402
from lab.engine import event as ev  # noqa: E402
from lab.engine import replay_runner as rr  # noqa: E402
from lab.parity import compare as C  # noqa: E402
from lab.parity import h03_setup  # noqa: E402
from lab.parity.h04_local import max_notional  # noqa: E402

HERE = Path(__file__).resolve().parent
LAB = HERE.parent
BASE = HERE / "absorb-parity.yaml"
OUT = HERE / "out"
RESULT = HERE / "result.json"
TIME_EXIT_MS = 30 * 60_000
MIN_MATCH = 0.90
VENUE = C.VENUE


def spec_h03():
    return yaml.safe_load((LAB / "hypotheses" / "H03.yaml").read_text(encoding="utf-8"))


def grid_sets(spec):
    """The 8 registered sets in grid order (cluster_share, entry_mode, target_r), numbered from 1."""
    ax = spec["grid"]["axes"]
    return [{"cluster_share": float(c), "entry_mode": str(m), "target_r": float(r)}
            for c in ax["cluster_share"]["values"] for m in ax["entry_mode"]["values"] for r in ax["target_r"]["values"]]


def instance_file(params, symbol, set_no, folder):
    base = yaml.safe_load(BASE.read_text(encoding="utf-8"))
    base["id"] = f"absorb-{symbol.lower().removesuffix('usdt')}-s{set_no}"
    base["instruments"] = [f"{VENUE}:{symbol}:perp"]
    p = base["params"]
    p["cluster_share"] = str(params["cluster_share"])
    p["target_r"] = str(params["target_r"])
    p["max_notional_usd"] = str(int(max_notional(symbol)))
    folder.mkdir(parents=True, exist_ok=True)
    path = folder / f"{base['id']}.yaml"
    path.write_text(yaml.safe_dump(base, sort_keys=False), encoding="utf-8")
    return path


def event_trades(conn, symbol, start, trade_from, end, params, clock):
    md = ev.load_pf(conn, VENUE, symbol, start, end)
    gaps = h03_setup.trades_gaps(conn, VENUE, symbol, start, end)
    sigs = h03_setup.signals(md, start, end, params, trade_from, gaps)
    cfg = ev.Config(venue=VENUE, symbol=symbol, latency_ms=50.0, fee_tiers=("retail",))
    trades, cnt = ev.simulate(md, sigs, cfg)
    rows = []
    for r in trades.to_dict("records"):
        notional = r["entry_px"] * r["qty"]
        closed = r["exit_reason"] != "end" and not (
            r["exit_reason"] == "time" and pd.Timestamp(r["exit_t"]) >= pd.Timestamp(end) - timedelta(seconds=90))
        net = r["net_usd"] + r["funding_bps"] / 1e4 * notional  # without funding, as the replay fills
        rows.append({"entry_t": C.runtime_clock(clock, r["entry_t"]), "side": int(r["side"]), "entry_px": float(r["entry_px"]),
                     "qty": float(r["qty"]), "exit_t": C.runtime_clock(clock, r["exit_t"]), "exit_px": float(r["exit_px"]),
                     "exit_reason": r["exit_reason"], "net_usd": net if closed else float("nan"),
                     "net_bps": net / notional * 1e4 if closed else float("nan"), "closed": closed,
                     "funding_bps": float(r["funding_bps"])})
    return rows, cnt, len(sigs)


def _iso(t):
    return pd.Timestamp(t).tz_convert("UTC").strftime("%Y-%m-%dT%H:%M:%SZ")


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--from", dest="start")
    ap.add_argument("--to", dest="end")
    ap.add_argument("--symbols")
    ap.add_argument("--sets", default="1,3,5,7", help="market entry sets of H03.yaml (1, 3, 5, 7)")
    ap.add_argument("--warmup-mins", type=int, default=180)
    ap.add_argument("--workers", type=int, default=3)
    ap.add_argument("--no-build", action="store_true")
    ap.add_argument("--result", default=str(RESULT))
    ap.add_argument("--bin")
    a = ap.parse_args(argv)

    spec = spec_h03()
    start = pd.Timestamp(a.start) if a.start else pd.Timestamp(spec["data_spec"]["from"])
    end = pd.Timestamp(a.end) if a.end else pd.Timestamp.now(tz="UTC").floor("D")
    symbols = a.symbols.split(",") if a.symbols else list(spec["data_spec"]["instruments"])
    sets = grid_sets(spec)
    chosen = [(int(n), sets[int(n) - 1]) for n in a.sets.split(",")]
    if any(p["entry_mode"] != "market" for _, p in chosen):
        raise SystemExit("only market entry sets have a Rust twin")

    conn = db.connect()
    pieces, skipped = rr.pieces((start, end), conn=conn, venue=VENUE, warmup=a.warmup_mins)
    print(f"window {_iso(start)} .. {_iso(end)}: {len(pieces)} pieces, {len(skipped)} skipped", flush=True)
    bin_name, commit = C.given_binary(a.bin) if a.bin else rr.binary(C.REPO, build=not a.no_build)
    print(f"replay binary {bin_name}", flush=True)

    jobs = []
    for n, params in chosen:
        for sym in symbols:
            for k, (p_from, p_to, wu) in enumerate(pieces):
                folder = OUT / "replay_h03" / f"{commit[:12]}/s{n}" / sym
                inst = instance_file(params, sym, n, folder)
                jobs.append(((n, sym, k), inst, p_from, p_to, wu, C.piece_dir(folder, k, p_from, p_to)))
    outs = C.run_replays(jobs, bin_name, workers=a.workers)
    conn.close()
    conn = db.connect()  # the first one idles through the replays and may be dropped
    clock = C.load_clock(conn, start, end)

    per_set = {}
    for n, params in chosen:
        ev_all, rp_all, counters = [], [], {}
        for sym in symbols:
            for k, (p_from, p_to, wu) in enumerate(pieces):
                _, fills, _ = rr.read_outputs(outs[(n, sym, k)])
                rp = C.replay_trades(fills.sort_values("ts", kind="stable"), TIME_EXIT_MS)
                p_start = pd.Timestamp(p_from) - timedelta(minutes=wu)
                et, cnt, nsig = event_trades(conn, sym, p_start, pd.Timestamp(p_from), pd.Timestamp(p_to), params, clock)
                for t in rp + et:
                    t.update(symbol=sym, piece=k)
                rp_all += rp
                ev_all += et
                c = counters.setdefault(sym, {"signals": 0, "skipped_busy": 0, "skipped_stale": 0})
                c["signals"] += nsig
                c["skipped_busy"] += cnt["skipped_busy"]
                c["skipped_stale"] += cnt["skipped_stale"]
                print(f"set {n} {sym} piece {k}: event {len(et)} trades, replay {len(rp)}", flush=True)
        C.MIN_MATCH = MIN_MATCH
        res = C.compare(ev_all, rp_all)
        res["checks"]["entries_matched"] = res["matched_share"] is not None and res["matched_share"] >= MIN_MATCH
        if res["status"] != "inconclusive":
            res["status"] = "passed" if all(res["checks"].values()) else "failed"
        res["params"] = params
        res["event_counters"] = counters
        res["per_instrument"] = {s: {"event": sum(t["symbol"] == s for t in ev_all),
                                     "replay": sum(t["symbol"] == s for t in rp_all)} for s in symbols}
        per_set[str(n)] = res
        (OUT / "trades").mkdir(parents=True, exist_ok=True)
        pd.DataFrame(ev_all).to_csv(OUT / "trades" / f"event_h03_s{n}.csv", index=False)
        pd.DataFrame(rp_all).to_csv(OUT / "trades" / f"replay_h03_s{n}.csv", index=False)

    statuses = [v["status"] for v in per_set.values()]
    status = "failed" if "failed" in statuses else ("inconclusive" if "inconclusive" in statuses else "passed")
    record = {
        "status": status, "task": "F4-13f", "hypothesis": "H03 v1",
        "engines": {"event": "research/lab/engine/event.py", "replay": f"absorb plug-in, replay --source pf, {bin_name}"},
        "setup": "research/lab/setups/h03.py (F4-11) via research/lab/parity/h03_setup.py (piece prints only)",
        "not_ported": "entry_mode limit (sets 2, 4, 6, 8): no Rust twin; this record covers the market entry sets",
        "commit": commit,
        "window": {"from": _iso(start), "to": _iso(end), "warmup_mins": a.warmup_mins,
                   "pieces": [{"from": _iso(f), "to": _iso(t)} for f, t, _ in pieces], "skipped": skipped},
        "symbols": symbols,
        "tolerance": {"matched_share_min": MIN_MATCH, "match_s": C.MATCH_S, "entry_px_bps": C.PRICE_BPS,
                      "total_net": "event - replay <= 1 SE of the replay total", "min_trades": C.MIN_TRADES,
                      "worse_in_event": "allowed"},
        "sets": per_set, "created_at": _iso(pd.Timestamp.now(tz="UTC")),
    }
    path = Path(a.result)
    old = json.loads(path.read_text(encoding="utf-8")) if path.exists() else {}
    if "hypotheses" not in old:  # a single H04 record from compare.py: move it under its key
        old = {"hypotheses": {f"H04@v1": old}} if old.get("hypothesis") else {"hypotheses": {}}
    old["hypotheses"]["H03@v1"] = record
    path.write_text(json.dumps(old, indent=2, default=str) + "\n", encoding="utf-8")
    for n, v in per_set.items():
        print(f"set {n}: {v['status']} | event {v['trades_event']} replay {v['trades_replay']} matched {v['matched']}"
              f" ({v['matched_share']}) | px better>2bps {v['entry_px_diff_bps']['event_better_gt_2bps']}"
              f" | net event {v['total_net_usd']['event']:.2f} replay {v['total_net_usd']['replay']:.2f}"
              f" se {v['total_net_usd']['se_replay']}", flush=True)
    print(f"parity {status} -> {path}")
    return 0 if status == "passed" else 1


if __name__ == "__main__":
    sys.exit(main())
