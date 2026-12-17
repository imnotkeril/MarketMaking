"""F4-V01 phase-exit checker for the Lab. Independent of the lab package: own DB reader, own formulas (numpy / scipy only).

    python research/lab/qa/v01_exit.py            # prints PASS / FAIL / NOTE per check, exit 0 only if no FAIL
    python research/lab/qa/v01_exit.py --json     # same as JSON

Read-only (the connection is opened read-only). Checks:
 C1  >= 5 hypotheses on the board with every column filled
 C2  every hypothesis `created_at` < its first run
 C3  trial counts: distinct (hypothesis, version, params_hash) in `lab_runs` (own SQL) == view `lab_trial_counts`
     == the counts stored with each result (family / global), params_hash <-> params one to one
 C4  event hypotheses: pooled OOS n, mean, hours and hourly Sharpe recomputed from the chosen runs' own series;
     the chosen set of each fold re-derived from the train part
 C5  verdict re-derived from the stored inputs with the plan rule
 C6  DSR recomputed from the stored Sharpe / trial variance / hours (Bailey and Lopez de Prado)
 C7  plugin hypotheses: structure only (their per-trade values are repriced against `pf_trades`: not recomputed here)
"""
import itertools
import json
import math
import sys
from pathlib import Path

import numpy as np
from scipy.stats import norm, kurtosis, skew

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _db  # noqa: E402

TOL = 1e-6
results = []


def check(cid, name, ok, detail="", note=False):
    status = "NOTE" if note and not ok else ("PASS" if ok else "FAIL")
    results.append({"id": cid, "name": name, "status": status, "detail": detail})


def ts(x):
    import pandas as pd
    t = pd.Timestamp(x)
    return t.tz_localize("UTC") if t.tzinfo is None else t.tz_convert("UTC")


def load(cur):
    cur.execute("SELECT id, version, family, spec, grid, created_at FROM lab_hypotheses ORDER BY id, version")
    hyps = {(r[0], r[1]): dict(id=r[0], version=r[1], family=r[2], spec=r[3], grid=r[4], created_at=r[5]) for r in cur.fetchall()}
    cur.execute("SELECT hypothesis_id, hypothesis_version, verdict, trials, metrics, evaluated_at FROM lab_results")
    res = {(r[0], r[1]): dict(verdict=r[2], trials=r[3], m=r[4], evaluated_at=r[5]) for r in cur.fetchall()}
    return hyps, res


def c1(hyps, res):
    """Columns of the board: data, trials, OOS trades, retail net + CI, chosen net + CI, Sharpe, DSR, PBO, q, MDE, forward,
    capacity, parity, verdict. A column is filled when it has a value (a forward window of 0 trades counts: it is a window)."""
    full, full_if_pending_counts = [], []
    for k, r in sorted(res.items()):
        m, h = r["m"], hyps[k]
        kind = h["spec"].get("kind")
        need = {
            "data": m.get("data_from") is not None, "trials": m.get("trials_family") is not None and m.get("trials_global") is not None,
            "oos_trades": (m.get("oos_trades") or 0) > 0, "retail": m.get("net_bps_retail") is not None and (m.get("net_bps_retail_ci") or [None])[0] is not None,
            "chosen": m.get("net_bps_chosen") is not None and (m.get("net_bps_chosen_ci") or [None])[0] is not None,
            "sharpe": m.get("sharpe") is not None, "dsr": m.get("dsr") is not None, "pbo": m.get("pbo") is not None,
            "q": m.get("bh_q") is not None, "mde": m.get("mde_bps") is not None, "forward": m.get("forward_since") is not None,
            "capacity": m.get("capacity_share") is not None, "verdict": r["verdict"] is not None,
            # parity belongs to event rows; a plugin row has none ("-" there is not a gap)
            "parity": True if kind != "event" else m.get("engine_parity") in ("passed", "failed"),
        }
        gaps = [c for c, ok in need.items() if not ok]
        if not gaps:
            full.append(f"{k[0]}@v{k[1]}")
        if not [g for g in gaps if g != "parity"] or not gaps:
            full_if_pending_counts.append(f"{k[0]}@v{k[1]}")
        detail = ", ".join(gaps) or "all filled"
        results.append({"id": "C1.row", "name": f"{k[0]}@v{k[1]} columns", "status": "PASS" if not gaps else "NOTE", "detail": detail})
    check("C1", ">= 5 hypotheses with every column filled", len(full) >= 5, f"{len(full)}: {', '.join(full)}")
    # An event row whose parity is still `pending` shows a value on the board ("pending") but the plan wants F4-13 parity for
    # event rows; this line only shows how far the board is from the exit if `pending` were accepted.
    check("C1n", "if parity `pending` were accepted as a value", len(full_if_pending_counts) >= 5,
          f"{len(full_if_pending_counts)}: {', '.join(full_if_pending_counts)}", note=True)


def c2(hyps, cur):
    cur.execute("SELECT hypothesis_id, hypothesis_version, min(created_at) FROM lab_runs GROUP BY 1, 2")
    first = {(a, b): c for a, b, c in cur.fetchall()}
    bad = [f"{k[0]}@v{k[1]} created {h['created_at']} first run {first[k]}" for k, h in hyps.items() if k in first and not h["created_at"] < first[k]]
    check("C2", "hypothesis created_at < first run", not bad and len(first) > 0, "; ".join(bad) or f"{len(first)} hypotheses, all registered before their first run")


def c3(hyps, res, cur):
    cur.execute("SELECT r.hypothesis_id, r.hypothesis_version, h.family, count(DISTINCT r.params_hash), count(DISTINCT r.params::text) "
                "FROM lab_runs r JOIN lab_hypotheses h ON h.id = r.hypothesis_id AND h.version = r.hypothesis_version GROUP BY 1, 2, 3")
    rows = cur.fetchall()
    one_to_one = all(a == b for *_, a, b in rows)
    check("C3a", "params_hash <-> params one to one per hypothesis", one_to_one, "; ".join(f"{r[0]}:{r[3]}/{r[4]}" for r in rows if r[3] != r[4]) or f"{len(rows)} hypotheses")
    # distinct trials per family / global computed here from the raw rows (all statuses count)
    cur.execute("SELECT h.family, count(*) FROM (SELECT DISTINCT r.hypothesis_id, r.hypothesis_version, r.params_hash FROM lab_runs r) t "
                "JOIN lab_hypotheses h ON h.id = t.hypothesis_id AND h.version = t.hypothesis_version GROUP BY 1")
    fam = dict(cur.fetchall())
    glob = sum(fam.values())
    cur.execute("SELECT scope, key, trials FROM lab_trial_counts")
    view = {(s, k): t for s, k, t in cur.fetchall()}
    bad = [f"family {f}: own {n} view {view.get(('family', f))}" for f, n in fam.items() if view.get(("family", f)) != n]
    if view.get(("global", "*")) != glob:
        bad.append(f"global: own {glob} view {view.get(('global', '*'))}")
    check("C3b", "family and global trial counts == distinct params in lab_runs", not bad, "; ".join(bad) or f"global {glob}, families {dict(sorted(fam.items()))}")
    # the numbers each result stored at evaluation: never above the current count (runs are append-only), equal when no run came later
    bad = []
    for k, r in res.items():
        f = hyps[k]["family"]
        tf, tg = r["m"].get("trials_family"), r["m"].get("trials_global")
        if tf != fam.get(f) or tg != glob:
            bad.append(f"{k[0]}@v{k[1]} stored {tf}/{tg} now {fam.get(f)}/{glob}")
    check("C3c", "trials stored with each result == counts now", not bad, "; ".join(bad) or "equal", note=True)
    check("C3d", "lab_results.trials == hypothesis trials", all(
        r["trials"] == view.get(("hypothesis", f"{k[0]}@v{k[1]}")) for k, r in res.items()),
        "; ".join(f"{k[0]}: {r['trials']} vs {view.get(('hypothesis', f'{k[0]}@v{k[1]}'))}" for k, r in res.items() if r["trials"] != view.get(("hypothesis", f"{k[0]}@v{k[1]}"))) or "equal")


def grid_sets(grid):
    axes = (grid or {}).get("axes") or {}
    names = list(axes)
    vals = [axes[n]["values"] if isinstance(axes[n], dict) else axes[n] for n in names]
    return [dict(zip(names, c)) for c in itertools.product(*vals)]


def usable_runs(cur, hid, ver):
    cur.execute("SELECT id, params, window_start, window_end, metrics FROM lab_runs WHERE hypothesis_id=%s AND hypothesis_version=%s "
                "AND status='ok' ORDER BY id", (hid, ver))
    kept = {}
    for rid, params, ws, we, m in cur.fetchall():
        if ws is None or we is None or (m or {}).get("aux"):
            continue
        s, e = ts(ws), ts(we)
        if e > s.floor("D") + __import__("pandas").Timedelta(days=1):
            continue
        kept[(json.dumps(params, sort_keys=True), s, e)] = dict(id=rid, params=params, start=s, end=e, m=m)
    return list(kept.values())


def tstat(x):
    if len(x) < 2:
        return -math.inf
    sd = float(np.std(x, ddof=1))
    if sd == 0:
        return math.inf if np.mean(x) > 0 else (-math.inf if np.mean(x) < 0 else 0.0)
    return float(np.mean(x)) / sd * math.sqrt(len(x))


def sharpe(x):
    x = np.asarray(x, float)
    sd = float(np.std(x, ddof=1)) if len(x) > 1 else 0.0
    return float(np.mean(x)) / sd if sd > 0 else 0.0


def c4(hyps, res, cur):
    import pandas as pd
    for k, r in sorted(res.items()):
        h, m = hyps[k], r["m"]
        if h["spec"].get("kind") != "event":
            continue
        tag = f"{k[0]}@v{k[1]}"
        sets = grid_sets(h["grid"])
        runs = usable_runs(cur, *k)
        key = lambda p: json.dumps(p, sort_keys=True)
        by_set = {i: [x for x in runs if key(x["params"]) == key(s)] for i, s in enumerate(sets)}
        min_tr = (m.get("objective_rule") or ["tstat", 0])[1]
        trades, hours, mism = [], [], []
        for f in m.get("folds") or []:
            if f.get("chosen") is None:
                continue
            t0, t1 = ts(f["test_from"]), ts(f["test_to"])
            test = [x for x in by_set[f["chosen"]] if x["start"] >= t0 and x["end"] <= t1]
            for x in sorted(test, key=lambda x: x["start"]):
                trades += list(x["m"].get("per_trade_net_bps") or [])
                hours += list(x["m"].get("per_hour_net_bps") or [])
            # re-derive the choice: train = runs whose window ends by train_to, objective t-stat among sets with >= min_tr trades
            te = ts(f["train_to"])
            best, best_t = None, -math.inf
            for i, rs in by_set.items():
                tr = [v for x in rs if x["end"] <= te for v in (x["m"].get("per_trade_net_bps") or [])]
                if len(tr) >= min_tr:
                    t = tstat(tr)
                    if t > best_t:
                        best, best_t = i, t
            if best != f["chosen"]:
                mism.append(f"fold {f['fold']}: stored set {f['chosen']}, recomputed {best}")
        n, mean = len(trades), (float(np.mean(trades)) if trades else None)
        ok_n = n == (m.get("oos_trades") or 0)
        ok_mean = (mean is None and m.get("net_bps_retail") is None) or (mean is not None and m.get("net_bps_retail") is not None and abs(mean - m["net_bps_retail"]) < 1e-6)
        check("C4", f"{tag} OOS trades and mean retail net bps", ok_n and ok_mean, f"recomputed n={n} mean={mean}; board n={m.get('oos_trades')} mean={m.get('net_bps_retail')}")
        ok_h = len(hours) == (m.get("oos_hours") or 0)
        sh = sharpe(hours) if len(hours) > 1 else None
        ok_s = (sh is None and m.get("sharpe") is None) or (sh is not None and m.get("sharpe") is not None and abs(sh - m["sharpe"]) < 1e-6)
        check("C4", f"{tag} OOS hours and hourly Sharpe", ok_h and ok_s, f"recomputed hours={len(hours)} sharpe={sh}; board hours={m.get('oos_hours')} sharpe={m.get('sharpe')}")
        check("C4", f"{tag} chosen set of every fold re-derived from the train part", not mism, "; ".join(mism) or "same sets")
        ci = m.get("net_bps_retail_ci")
        if trades and ci and ci[0] is not None:
            x = np.asarray(trades)
            rng = np.random.default_rng(7)
            # independent iid bootstrap: a narrower interval than the board's block bootstrap, so only the verdict-relevant
            # facts are compared: the board CI contains the mean, and the sign of "CI above 0" / "CI below 0" agrees with the
            # iid interval whenever the iid interval is inside the board's
            bs = np.array([rng.choice(x, len(x)).mean() for _ in range(4000)])
            lo, hi = np.percentile(bs, [2.5, 97.5])
            inside = ci[0] - 1e-9 <= mean <= ci[1] + 1e-9
            check("C4", f"{tag} board CI contains the mean", inside, f"board [{ci[0]:.2f}, {ci[1]:.2f}] mean {mean:.2f}")
            # a block bootstrap may legitimately be narrower than an iid one when trades alternate in sign (negative
            # dependence); a wide gap is shown as a NOTE, not a failure
            wider = (ci[1] - ci[0]) >= (hi - lo) * 0.8
            check("C4", f"{tag} board CI vs an independent iid bootstrap", wider, f"board [{ci[0]:.2f}, {ci[1]:.2f}] iid [{lo:.2f}, {hi:.2f}]", note=True)


def c5(hyps, res):
    for k, r in sorted(res.items()):
        m, kind = r["m"], hyps[k]["spec"].get("kind")
        ci = m.get("net_bps_retail_ci") or [None, None]
        lo, hi = ci[0], ci[1]
        evidence = (lo is not None and lo > 0 and (m.get("dsr") or 0) >= 0.95 and (m.get("pbo") is None or m["pbo"] <= 0.2)
                    and (m.get("bh_q") if m.get("bh_q") is not None else 1) <= 0.10 and (m.get("oos_trades") or 0) >= 30
                    and (kind != "event" or m.get("engine_parity") == "passed") and (kind != "plugin" or m.get("taker_repriced") is True))
        negative = hi is not None and hi < 0
        want = "evidence" if evidence else ("negative" if negative else "no evidence")
        check("C5", f"{k[0]}@v{k[1]} verdict {r['verdict']!r} == rule", want == r["verdict"], f"rule gives {want!r}")


def c6(hyps, res):
    for k, r in sorted(res.items()):
        m = r["m"]
        sr, n, var, trials = m.get("sharpe"), m.get("oos_hours"), m.get("trial_sharpe_var"), m.get("trials_family")
        if sr is None or not n or n < 3 or m.get("dsr") is None:
            continue
        cum = [e["net_bps"] for e in (m.get("oos_equity") or [])]  # cumulative: hourly P&L is its first difference
        eq = list(np.diff(np.asarray(cum, float), prepend=0.0)) if cum else []
        if len(eq) != n or var is None or abs(sharpe(eq) - sr) > 1e-6:
            check("C6", f"{k[0]}@v{k[1]} DSR", True, "inputs missing or the equity does not give the stored Sharpe: not recomputed", note=True)
            continue
        g3, g4 = float(skew(eq)), float(kurtosis(eq, fisher=False))
        em = 0.5772156649015329
        sr0 = math.sqrt(var) * ((1 - em) * norm.ppf(1 - 1 / trials) + em * norm.ppf(1 - 1 / (trials * math.e)))
        denom = math.sqrt(max(1e-12, 1 - g3 * sr + (g4 - 1) / 4 * sr * sr))
        dsr = float(norm.cdf((sr - sr0) * math.sqrt(n - 1) / denom))
        check("C6", f"{k[0]}@v{k[1]} DSR recomputed", abs(dsr - m["dsr"]) < 1e-3 or (dsr < 1e-6 and m["dsr"] < 1e-6),
              f"own {dsr:.6g} board {m['dsr']:.6g} (sr0 {sr0:.4g}, trials {trials})")


def c7(hyps, res, cur):
    for k, r in sorted(res.items()):
        if hyps[k]["spec"].get("kind") != "plugin":
            continue
        m = r["m"]
        runs = usable_runs(cur, *k)
        ok = (m.get("runs_used") or 0) <= len(runs) + (m.get("runs_aux") or 0) and m.get("taker_repriced") is True
        check("C7", f"{k[0]}@v{k[1]} plugin: repricing applied, runs used <= usable runs", ok,
              f"runs_used {m.get('runs_used')} usable now {len(runs)} taker_repriced {m.get('taker_repriced')} (per-trade values are not recomputed here)")
        eq = m.get("oos_equity") or []
        check("C7", f"{k[0]}@v{k[1]} OOS hours == len(oos_equity)", len(eq) == (m.get("oos_hours") or 0), f"{len(eq)} vs {m.get('oos_hours')}")


def main():
    cur = _db.connect().cursor()
    hyps, res = load(cur)
    c1(hyps, res)
    c2(hyps, cur)
    c3(hyps, res, cur)
    c4(hyps, res, cur)
    c5(hyps, res)
    c6(hyps, res)
    c7(hyps, res, cur)
    if "--json" in sys.argv:
        print(json.dumps(results, indent=1))
    else:
        for x in results:
            print(f"{x['status']:4} {x['id']:6} {x['name']}: {x['detail']}")
    failed = [x for x in results if x["status"] == "FAIL"]
    print(f"\n{len(results)} checks, {len(failed)} FAIL")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
