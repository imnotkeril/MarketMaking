"""Engine parity (F4-13): H04 through the Rust replay (plug-in `fbo`) and through the Python event engine, trade by trade.

    PYTHONPATH=research python research/lab/parity/compare.py [--from T] [--to T] [--symbols A,B] [--sets 1,2]
        [--setup h04|local] [--bin replay_lab_<commit>]

Windows: the H04 data window (`data_spec.from` .. the end of the last full UTC day), cut at the holes of the recording
(`lab.data.pf.segments`, a gap > 16 s), each piece cold with a `--warmup-mins` warmup inside it in BOTH engines (the
replay mutes orders then; the event engine drops signals before it, their levels still used up). Both engines read the
same prints from the piece start on, so the level map (15-minute bars from those prints) and the volume history are the
same in both.

Replay: `replay --source pf` in Docker `f332-rust:1.96` (`cargo --offline`, registry `mm-cargo-reg`, target volume
`mm-f413`, `-j 3`, `--memory 6g`), read-only database, base instance `fbo-parity.yaml`. Event engine:
`lab.engine.event.simulate` with `--setup`:
- `h04` (default): F4-11's real setup `lab.setups.h04`, fed through `h04_setup` with the replay's input (no history
  before the piece, level klines = 15-minute bars of the piece prints as `fbo` builds them), so the levels are identical;
- `local`: `h04_local.H04Local`, a line-by-line twin of `fbo` (engine-only check: the trade plans are the same).
`--bin` reuses a built replay binary when crates/ has not changed since its commit.

Tolerance (plan F4-13, fixed before the first run):
- >= 95 % of entries matched: same instrument and side, entry times within 1 s; share = matched / max(event, replay);
- entry price within 2 bps on matched trades: a matched event entry BETTER than the replay one by more than 2 bps fails,
  a worse one is allowed (counted);
- total net (USD, after fees, without funding: replay fills carry none) within one standard error: event total - replay
  total <= SE, SE = sd(replay per-trade net) x sqrt(n); worse in the event engine is allowed.
Trades still open at a piece end (event `end`, replay not flat) are matched but left out of the totals.

Writes `research/lab/parity/result.json` (`status`: passed / failed / inconclusive) and the trade lists under
`research/lab/parity/out/` (git-ignored). Exit 0 only when parity passed.
"""
from __future__ import annotations

import argparse
import json
import math
import os
import sys
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
from decimal import Decimal
from pathlib import Path

os.environ.setdefault("LAB_REPLAY_VOLUME", "mm-f413")

import numpy as np  # noqa: E402
import pandas as pd  # noqa: E402
import yaml  # noqa: E402

from lab.data import db, pf  # noqa: E402
from lab.engine import event as ev  # noqa: E402
from lab.engine import replay_runner as rr  # noqa: E402
from lab.parity import h04_setup  # noqa: E402
from lab.parity.h04_local import H04Local, Rules, max_notional  # noqa: E402

HERE = Path(__file__).resolve().parent
LAB = HERE.parent
REPO = LAB.parents[1]
OUT = HERE / "out"
RESULT = HERE / "result.json"
BASE = HERE / "fbo-parity.yaml"
VENUE = "binance_usdm"
MATCH_S = 1.0
MIN_MATCH = 0.95
PRICE_BPS = 2.0
MIN_TRADES = 10  # fewer matched-or-not entries than this: inconclusive, not passed


def spec_h04():
    return yaml.safe_load((LAB / "hypotheses" / "H04.yaml").read_text(encoding="utf-8"))


def grid_sets(spec):
    """The 8 registered sets in grid order (bar_min, volume_x, target), numbered from 1."""
    ax = spec["grid"]["axes"]
    out = []
    for b in ax["bar_min"]["values"]:
        for v in ax["volume_x"]["values"]:
            for t in ax["target"]["values"]:
                out.append({"bar_min": int(b), "volume_x": float(v), "target": str(t)})
    return out


def default_window(spec):
    start = pd.Timestamp(spec["data_spec"]["from"])
    end = pd.Timestamp(datetime.now(timezone.utc)).floor("D")
    return start, end


# -- replay side ---------------------------------------------------------------------------------------------------------

def instance_file(params, symbol, set_no, folder):
    base = yaml.safe_load(BASE.read_text(encoding="utf-8"))
    base["id"] = f"fbo-{symbol.lower().removesuffix('usdt')}-s{set_no}"
    base["instruments"] = [f"{VENUE}:{symbol}:perp"]
    p = base["params"]
    p["bar_min"] = int(params["bar_min"])
    p["volume_x"] = str(params["volume_x"])
    p["target"] = params["target"]
    p["max_notional_usd"] = str(int(max_notional(symbol)))
    folder.mkdir(parents=True, exist_ok=True)
    path = folder / f"{base['id']}.yaml"
    path.write_text(yaml.safe_dump(base, sort_keys=False), encoding="utf-8")
    return path


def replay_trades(fills, time_exit_ms):
    """Flat-to-flat trips of one instance: entry time / side / VWAP, exit, net USD after fees (no funding)."""
    out, cur, held = [], None, Decimal(0)
    for r in fills.itertuples():
        s = 1 if r.side == "buy" else -1
        q, px, fee = Decimal(r.qty), Decimal(r.price), Decimal(r.fee)
        if cur is None:
            cur = {"entry_t": r.ts, "side": s, "in_q": Decimal(0), "in_v": Decimal(0), "out_q": Decimal(0),
                   "out_v": Decimal(0), "cash": Decimal(0), "fees": Decimal(0), "exit_t": None, "roles": set()}
        if s == cur["side"]:
            cur["in_q"] += q
            cur["in_v"] += q * px
        else:
            cur["out_q"] += q
            cur["out_v"] += q * px
            cur["roles"].add(r.role)
            cur["exit_t"] = r.ts
        cur["cash"] -= s * q * px
        cur["fees"] += fee
        held += s * q
        if held == 0:
            out.append(_trip(cur, time_exit_ms, closed=True))
            cur = None
    if cur is not None:
        out.append(_trip(cur, time_exit_ms, closed=False))
    return out


def _trip(c, time_exit_ms, closed):
    entry_px = float(c["in_v"] / c["in_q"])
    notional = entry_px * float(c["in_q"])
    net = float(c["cash"] - c["fees"]) if closed else math.nan
    if not closed:
        reason = "open"
    elif "maker" in c["roles"]:
        reason = "target"
    elif (c["exit_t"] - c["entry_t"]) >= pd.Timedelta(milliseconds=time_exit_ms):
        reason = "time"
    else:
        reason = "stop"
    return {"entry_t": c["entry_t"], "side": c["side"], "entry_px": entry_px, "qty": float(c["in_q"]),
            "exit_t": c["exit_t"], "exit_px": float(c["out_v"] / c["out_q"]) if c["out_q"] else math.nan,
            "exit_reason": reason, "net_usd": net, "net_bps": net / notional * 1e4 if closed else math.nan,
            "closed": closed}


def piece_dir(folder, k, p_from, p_to):
    """Cache dir of one replay piece: start AND end (a piece that grows must not reuse the shorter run)."""
    return folder / f"p{k}_{p_from:%Y%m%dT%H%M}_{p_to:%Y%m%dT%H%M}"


def run_replays(jobs, bin_name, *, workers=3):
    """jobs: [(key, instance_file, start, end, warmup, out_dir)] -> {key: out_dir}. A finished output dir is reused."""
    def one(job):
        key, inst, start, end, warmup, out = job
        if not (out / "summary.json").exists():
            rr.run_replay(bin_name, inst, start, end, warmup, out)
        return key, out
    with ThreadPoolExecutor(max_workers=workers) as ex:
        return dict(ex.map(one, jobs))


# -- event side ----------------------------------------------------------------------------------------------------------

def event_trades(conn, symbol, start, trade_from, end, params, setup="h04", clock=None, sig_fn=None):
    md = ev.load_pf(conn, VENUE, symbol, start, end)
    gaps = h04_setup.trades_gaps(conn, VENUE, symbol, start, end)  # fbo starts anew at each (Flow::new)
    if sig_fn is not None:  # another hypothesis (compare_h02): signals(md, start, end, params, trade_from, gaps)
        sigs = sig_fn(md, start, end, params, trade_from, gaps)
    elif setup == "h04":
        sigs = h04_setup.signals(md, start, end, params, trade_from, gaps)
    else:
        sigs = [x for part, _, _ in h04_setup.split(md, start, end, gaps)
                for x in H04Local().signals(part, {**params, "trade_from": trade_from})]
    cfg = ev.Config(venue=VENUE, symbol=symbol, latency_ms=50.0, fee_tiers=("retail",))
    trades, cnt = ev.simulate(md, sigs, cfg)
    rows = []
    for r in trades.to_dict("records"):
        notional = r["entry_px"] * r["qty"]
        # the setup caps the time exit 30 s before its segment (= piece) end; the replay leaves such a trade open
        closed = r["exit_reason"] != "end" and not (
            r["exit_reason"] == "time" and pd.Timestamp(r["exit_t"]) >= pd.Timestamp(end) - timedelta(seconds=90))
        net = r["net_usd"] + r["funding_bps"] / 1e4 * notional  # without funding, as the replay fills
        rt = (lambda x: runtime_clock(clock, x)) if clock is not None else (lambda x: x)
        rows.append({"entry_t": rt(r["entry_t"]), "side": int(r["side"]), "entry_px": float(r["entry_px"]),
                     "qty": float(r["qty"]), "exit_t": rt(r["exit_t"]), "exit_px": float(r["exit_px"]),
                     "exit_reason": r["exit_reason"], "net_usd": net if closed else math.nan,
                     "net_bps": net / notional * 1e4 if closed else math.nan, "closed": closed,
                     "funding_bps": float(r["funding_bps"])})
    return rows, cnt, len(sigs)


# -- clocks --------------------------------------------------------------------------------------------------------------

JUMP_MS = 250  # source_pf.rs: neighbouring offsets further apart are a clock jump


def load_clock(conn, start, end):
    """`pf_clock` (ts, offset_ms = exchange - host) of the venue around [start, end)."""
    df = db.frame(conn, "SELECT ts, offset_ms FROM pf_clock WHERE venue = %s AND ts >= %s AND ts < %s ORDER BY ts",
                  (VENUE, pd.Timestamp(start) - timedelta(days=1), pd.Timestamp(end) + timedelta(days=1)))
    return (pd.to_datetime(df["ts"], utc=True).astype("int64").to_numpy() // 1_000_000,
            df["offset_ms"].to_numpy(dtype=np.int64))


def runtime_clock(clock, t):
    """The replay's runtime clock of a row received at `t` (`Offsets::runtime_clock`): local + the measured offset,
    interpolated between two measurements, across a jump the one closer to the exchange time (taken = local here: the
    recorded ts_local is within ~50 ms of exchange time)."""
    ts, off = clock
    t = pd.Timestamp(t)
    if not len(ts):
        return t
    ms = t.value // 1_000_000
    nxt = int(np.searchsorted(ts, ms, side="right"))
    if nxt == 0 or nxt == len(ts):
        add = float(off[min(nxt, len(ts) - 1)])
    else:
        (t0, a), (t1, b) = (ts[nxt - 1], off[nxt - 1]), (ts[nxt], off[nxt])
        if abs(a - b) <= JUMP_MS:
            add = a + (b - a) * (ms - t0) / max(t1 - t0, 1)
        else:
            add = float(a if abs(a) <= abs(b) else b)
    return t + pd.Timedelta(milliseconds=add)


# -- comparison ----------------------------------------------------------------------------------------------------------

def match(event, replay, tol_s=MATCH_S):
    """Greedy one-to-one by time: each replay entry takes the nearest unmatched event entry of the same side within tol."""
    pairs, used = [], set()
    for j, r in sorted(enumerate(replay), key=lambda x: x[1]["entry_t"]):
        best, best_dt = None, None
        for i, e in enumerate(event):
            if i in used or e["side"] != r["side"]:
                continue
            dt = abs((e["entry_t"] - r["entry_t"]).total_seconds())
            if dt <= tol_s and (best_dt is None or dt < best_dt):
                best, best_dt = i, dt
        if best is not None:
            used.add(best)
            pairs.append((best, j, best_dt))
    return pairs


def compare(event, replay):
    """Tolerance numbers over all instruments. `event` / `replay`: lists of trade dicts with `symbol`."""
    pairs = []
    for sym in sorted({t["symbol"] for t in event + replay}):
        e = [t for t in event if t["symbol"] == sym]
        r = [t for t in replay if t["symbol"] == sym]
        pairs += [(e[i], r[j], dt) for i, j, dt in match(e, r)]
    n_e, n_r, n_m = len(event), len(replay), len(pairs)
    share = n_m / max(n_e, n_r) if max(n_e, n_r) else None
    # side-signed: > 0 = the event engine paid more than the replay (worse)
    px = [e["side"] * (e["entry_px"] / r["entry_px"] - 1) * 1e4 for e, r, _ in pairs]
    better = sum(1 for x in px if x < -PRICE_BPS)
    worse = sum(1 for x in px if x > PRICE_BPS)
    ce = [t["net_usd"] for t in event if t["closed"]]
    cr = [t["net_usd"] for t in replay if t["closed"]]
    tot_e, tot_r = float(np.sum(ce)) if ce else 0.0, float(np.sum(cr)) if cr else 0.0
    se = float(np.std(cr, ddof=1) * math.sqrt(len(cr))) if len(cr) > 1 else None
    diff = tot_e - tot_r
    checks = {
        "entries_matched": share is not None and share >= MIN_MATCH,
        "entry_price": better == 0,
        "total_net": se is not None and diff <= se,
    }
    if max(n_e, n_r) < MIN_TRADES:
        status = "inconclusive"
    else:
        status = "passed" if all(checks.values()) else "failed"
    same_exit = sum(1 for e, r, _ in pairs if e["exit_reason"] == r["exit_reason"] or
                    (e["exit_reason"] == "end" and r["exit_reason"] == "open"))
    pe = [e["net_bps"] - r["net_bps"] for e, r, _ in pairs if e["closed"] and r["closed"]]
    return {
        "status": status, "checks": checks,
        "trades_event": n_e, "trades_replay": n_r, "matched": n_m, "matched_share": share,
        "entry_dt_s_max": max((dt for *_, dt in pairs), default=None),
        "entry_px_diff_bps": {"median": float(np.median(px)) if px else None, "max_abs": float(np.max(np.abs(px))) if px else None,
                              "event_better_gt_2bps": better, "event_worse_gt_2bps": worse},
        "exit_reason_same": same_exit,
        "matched_net_bps_diff_mean": float(np.mean(pe)) if pe else None,
        "total_net_usd": {"event": tot_e, "replay": tot_r, "event_minus_replay": diff, "se_replay": se,
                          "closed_event": len(ce), "closed_replay": len(cr)},
        "total_net_bps": {"event": float(np.nansum([t["net_bps"] for t in event if t["closed"]])),
                          "replay": float(np.nansum([t["net_bps"] for t in replay if t["closed"]]))},
    }


SETUPS = {
    "h04": "research/lab/setups/h04.py (F4-11) via research/lab/parity/h04_setup.py (piece prints only, level klines from "
           "the same prints as fbo)",
    "local": "research/lab/parity/h04_local.py (line-by-line twin of the fbo plug-in)",
}


def given_binary(name):
    """(name, commit) of an already built `replay_lab_<commit12>`; crates/ must be unchanged since that commit."""
    short = name.removeprefix("replay_lab_")
    commit = rr._git("rev-parse", short, cwd=REPO)
    if rr._git("diff", "--name-only", commit, "--", "crates", "Cargo.toml", "Cargo.lock", cwd=REPO):
        raise SystemExit(f"crates/ changed since {short}: {name} does not match this checkout")
    if rr._docker(rr._in_rust([], ["test", "-x", f"target/release/{name}"], REPO)).returncode:
        raise SystemExit(f"{name} is not in volume {rr.TARGET_VOLUME}")
    return name, commit


# -- main ----------------------------------------------------------------------------------------------------------------

def write_record(path, key, record):
    """Writes `record` under `hypotheses[key]` of the parity file, keeping the other hypotheses' records. A file that holds
    one bare record (older `compare.py`) is moved under its own key first (`eval.parity_record` reads both shapes)."""
    path = Path(path)
    old = json.loads(path.read_text(encoding="utf-8")) if path.exists() else {}
    if not isinstance(old.get("hypotheses"), dict):
        h = str(old.get("hypothesis", "")).split()
        old = {"hypotheses": {f"{h[0]}@v{h[1].lstrip('v')}": old} if len(h) == 2 else {}}
    old["hypotheses"][key] = record
    path.write_text(json.dumps(old, indent=2, default=str) + "\n", encoding="utf-8")


def _iso(t):
    return pd.Timestamp(t).tz_convert("UTC").strftime("%Y-%m-%dT%H:%M:%SZ")


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--from", dest="start")
    ap.add_argument("--to", dest="end")
    ap.add_argument("--symbols", help="comma list (default: the 10 of H04)")
    ap.add_argument("--sets", default="1", help="grid set numbers, 1-based in grid order (default 1 = 5 min, 1.5x, r3)")
    ap.add_argument("--warmup-mins", type=int, default=180, help="inside each piece, both engines (default 180)")
    ap.add_argument("--workers", type=int, default=3)
    ap.add_argument("--no-build", action="store_true")
    ap.add_argument("--result", default=str(RESULT))
    ap.add_argument("--setup", choices=("h04", "local"), default="h04",
                    help="event side: h04 = F4-11 lab.setups.h04 (default), local = h04_local (fbo twin)")
    ap.add_argument("--bin", help="built replay binary replay_lab_<commit12> to reuse (crates/ unchanged since)")
    a = ap.parse_args(argv)

    spec = spec_h04()
    w0, w1 = default_window(spec)
    start = pd.Timestamp(a.start) if a.start else w0
    end = pd.Timestamp(a.end) if a.end else w1
    symbols = a.symbols.split(",") if a.symbols else list(spec["data_spec"]["instruments"])
    sets = grid_sets(spec)
    chosen = [(int(n), sets[int(n) - 1]) for n in a.sets.split(",")]

    conn = db.connect()
    pieces, skipped = rr.pieces((start, end), conn=conn, venue=VENUE, warmup=a.warmup_mins)
    print(f"window {_iso(start)} .. {_iso(end)}: {len(pieces)} pieces, {len(skipped)} skipped", flush=True)
    bin_name, commit = given_binary(a.bin) if a.bin else rr.binary(REPO, build=not a.no_build)
    print(f"replay binary {bin_name}", flush=True)

    jobs, keys = [], []
    for n, params in chosen:
        for sym in symbols:
            for k, (p_from, p_to, wu) in enumerate(pieces):
                tag = f"{commit[:12]}/s{n}"
                folder = OUT / "replay" / tag / sym
                inst = instance_file(params, sym, n, folder)
                out = piece_dir(folder, k, p_from, p_to)
                jobs.append(((n, sym, k), inst, p_from, p_to, wu, out))
                keys.append((n, sym, k))
    outs = run_replays(jobs, bin_name, workers=a.workers)
    clock = load_clock(conn, start, end)  # replay stamps are on the runtime clock, event ones on ts_local

    per_set = {}
    for n, params in chosen:
        r = Rules.of(params)
        ev_all, rp_all, counters = [], [], {}
        for sym in symbols:
            for k, (p_from, p_to, wu) in enumerate(pieces):
                _, fills, _ = rr.read_outputs(outs[(n, sym, k)])
                fills = fills.sort_values("ts", kind="stable")
                rp = replay_trades(fills, r.time_exit_min * 60_000)
                p_start = pd.Timestamp(p_from) - timedelta(minutes=wu)
                et, cnt, nsig = event_trades(conn, sym, p_start, pd.Timestamp(p_from), pd.Timestamp(p_to), params,
                                             a.setup, clock)
                for t in rp:
                    t.update(symbol=sym, piece=k)
                for t in et:
                    t.update(symbol=sym, piece=k)
                rp_all += rp
                ev_all += et
                c = counters.setdefault(sym, {"signals": 0, "skipped_busy": 0, "skipped_stale": 0})
                c["signals"] += nsig
                c["skipped_busy"] += cnt["skipped_busy"]
                c["skipped_stale"] += cnt["skipped_stale"]
                print(f"set {n} {sym} piece {k}: event {len(et)} trades, replay {len(rp)}", flush=True)
        res = compare(ev_all, rp_all)
        res["params"] = params
        res["event_counters"] = counters
        res["per_instrument"] = {s: {"event": sum(t["symbol"] == s for t in ev_all),
                                     "replay": sum(t["symbol"] == s for t in rp_all)} for s in symbols}
        per_set[str(n)] = res
        tdir = OUT / "trades"
        tdir.mkdir(parents=True, exist_ok=True)
        pd.DataFrame(ev_all).to_csv(tdir / f"event_{a.setup}_s{n}.csv", index=False)
        pd.DataFrame(rp_all).to_csv(tdir / f"replay_s{n}.csv", index=False)

    statuses = [v["status"] for v in per_set.values()]
    status = "failed" if "failed" in statuses else ("inconclusive" if "inconclusive" in statuses else "passed")
    result = {
        "status": status,
        "task": "F4-13",
        "hypothesis": "H04 v1",
        "engines": {"event": "research/lab/engine/event.py", "replay": f"fbo plug-in, replay --source pf, {bin_name}"},
        "setup": SETUPS[a.setup],
        "commit": commit,
        "window": {"from": _iso(start), "to": _iso(end), "warmup_mins": a.warmup_mins,
                   "pieces": [{"from": _iso(f), "to": _iso(t)} for f, t, _ in pieces], "skipped": skipped},
        "symbols": symbols,
        "tolerance": {"matched_share_min": MIN_MATCH, "match_s": MATCH_S, "entry_px_bps": PRICE_BPS,
                      "total_net": "event - replay <= 1 SE of the replay total", "min_trades": MIN_TRADES,
                      "worse_in_event": "allowed"},
        "sets": per_set,
        "created_at": _iso(pd.Timestamp.now(tz="UTC")),
    }
    write_record(a.result, "H04@v1", result)
    for n, v in per_set.items():
        print(f"set {n}: {v['status']} | event {v['trades_event']} replay {v['trades_replay']} matched {v['matched']}"
              f" ({v['matched_share']}) | px better>2bps {v['entry_px_diff_bps']['event_better_gt_2bps']}"
              f" | net event {v['total_net_usd']['event']:.2f} replay {v['total_net_usd']['replay']:.2f}"
              f" se {v['total_net_usd']['se_replay']}", flush=True)
    print(f"parity {status} -> {a.result}")
    return 0 if status == "passed" else 1


if __name__ == "__main__":
    sys.exit(main())
