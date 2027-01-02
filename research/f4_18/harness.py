"""F4-18 harness: H01 v2 (density bounce on the perps deep book) with a frozen config and a once-only hold-out.

Stages (all offline, public recorder files only, no database, no network):
  verify   the frozen files still hash to FROZEN.sha256
  ready    is there enough recorded data (usable days per split part)?
  dev      all 8 parameter sets on the dev days; the frozen objective picks ONE set (`choice.json`)
  holdout  the chosen set, once, on the hold-out days; verdict; refuses to run twice
  run      verify -> ready -> dev -> holdout, the one command
  dry-run  the dev stage on the days recorded so far, clamped inside dev, labelled DRY RUN; never writes a choice

Closed 2026-12-26 (`CLOSED`): the command line refuses every stage that reads recorded data; `verify` and `ready` still work.

The split, the thresholds and the grid come from research/f4_18/H01_v2.yaml (`split`), nothing is set on the command line
except the data / output folders and the number of worker processes. The dev stage cannot read a hold-out day: every
window passes `guard_window`, and `lab.setups.h01v2.build` never reads an hour after its window.
"""
from __future__ import annotations

import hashlib
import json
import math
import subprocess
import sys
from concurrent.futures import ProcessPoolExecutor
from datetime import date, datetime, timedelta, timezone
from pathlib import Path

import numpy as np
import pandas as pd

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
if str(HERE.parent) not in sys.path:
    sys.path.insert(0, str(HERE.parent))  # research/ (package `lab`)

from lab import eval as lab_eval  # noqa: E402
from lab import registry  # noqa: E402
from lab.data import perps_rec  # noqa: E402
from lab.engine import event  # noqa: E402
from lab.run import param_sets  # noqa: E402
from lab.setups import h01v2  # noqa: E402

SPEC_PATH = HERE / "H01_v2.yaml"
FROZEN_PATH = HERE / "FROZEN.sha256"
CLOSED = ("H01 v2 is closed since 2026-12-26: insufficient data, no verdict, hold-out not read. "
          "A new try is a new version with its own dates (README.md)")
OUT = HERE / "out"
FROZEN_FILES = (  # what decides the trades; a change after the freeze is a new version or a committed amendment
    "research/f4_18/H01_v2.yaml",
    "research/lab/setups/h01v2.py",
    "research/lab/setups/h01.py",
    "research/lab/data/perps_rec.py",
    "research/lab/features/density.py",
    "research/lab/engine/event.py",
    "config/fees/binance_usdm.yaml",
)
DAY = timedelta(days=1)


class HarnessError(Exception):
    pass


# -- spec, freeze ---------------------------------------------------------------------------------------------------------

def load_spec(path=SPEC_PATH):
    return registry.load_spec(path)


def file_digest(rel, repo=REPO):
    """sha256 of a repo file with line endings normalised (the same on Windows and Linux checkouts)."""
    data = (repo / rel).read_bytes().replace(b"\r\n", b"\n")
    return hashlib.sha256(data).hexdigest()


def freeze_lines(repo=REPO):
    return [f"{file_digest(rel, repo)}  {rel}" for rel in FROZEN_FILES]


def verify(repo=REPO, frozen=FROZEN_PATH):
    """List of problems (empty = every frozen file hashes as recorded in FROZEN.sha256)."""
    if not frozen.exists():
        return ["FROZEN.sha256 is missing: the config is not frozen"]
    want = dict(line.split("  ", 1)[::-1] for line in frozen.read_text(encoding="utf-8").splitlines() if line.strip())
    bad = []
    for rel in FROZEN_FILES:
        if rel not in want:
            bad.append(f"{rel}: not listed in FROZEN.sha256")
        elif file_digest(rel, repo) != want[rel]:
            bad.append(f"{rel}: changed after the freeze")
    return bad


# -- split and data coverage ---------------------------------------------------------------------------------------------

def _d(s) -> date:
    return date.fromisoformat(str(s)[:10])


def split_of(spec):
    s = spec["split"]
    sp = {k: s[k] for k in s}
    for k in ("dev_from", "dev_to", "holdout_from", "holdout_to"):
        sp[k] = _d(sp[k])
    if not (sp["dev_from"] < sp["dev_to"] <= sp["holdout_from"] < sp["holdout_to"]):
        raise HarnessError("split dates must satisfy dev_from < dev_to <= holdout_from < holdout_to")
    return sp


def days_between(a: date, b: date):
    return [a + timedelta(days=i) for i in range((b - a).days)]


def window_of(day: date):
    s = pd.Timestamp(day, tz="UTC")
    return s, s + DAY


def guard_window(stage, start, end, sp):
    """The only gate to data: a dev window must end at or before `dev_to`, a hold-out window must lie in [holdout_from, holdout_to)."""
    s, e = pd.Timestamp(start), pd.Timestamp(end)
    lo, hi = ((sp["dev_from"], sp["dev_to"]) if stage in ("dev", "dry-run") else (sp["holdout_from"], sp["holdout_to"]))
    if s < pd.Timestamp(lo, tz="UTC") or e > pd.Timestamp(hi, tz="UTC"):
        raise HarnessError(f"{stage}: window {s:%Y-%m-%d %H:%M}..{e:%Y-%m-%d %H:%M} is outside [{lo}, {hi})")


def usable_symbol_days(spec, root=None, *, only=None, min_hours=None):
    """{day: [symbols]} with >= min_usable_hours hours holding both depth and trade files. `only` limits the days looked at."""
    sp = split_of(spec)
    need = sp["min_usable_hours"] if min_hours is None else min_hours
    cov = perps_rec.coverage(spec["data_spec"]["instruments"], root)
    out = {}
    for ds, per in cov.items():
        d = datetime.strptime(ds, "%Y%m%d").date()
        if only is not None and d not in only:
            continue
        syms = [s for s in spec["data_spec"]["instruments"]
                if len([h for h in per.get(s, ()) if h[:8] == ds]) >= need]
        if syms:
            out[d] = syms
    return out


def readiness(spec, root=None, today=None):
    """Counts of usable calendar days per part and the reasons it is not ready. A calendar day is usable with >=
    `min_symbols_per_day` usable instruments. Only whole UTC days before `today` count.

    `best_case` counts today and every later day as usable; `out_of_reach` names the minimums that even then stay unmet, so
    a lost recording is seen when it is lost and not on the day of the run."""
    sp = split_of(spec)
    today = today or datetime.now(timezone.utc).date()
    dev_days, hold_days = days_between(sp["dev_from"], sp["dev_to"]), days_between(sp["holdout_from"], sp["holdout_to"])
    cov = usable_symbol_days(spec, root)
    good = {d for d, s in cov.items() if len(s) >= sp["min_symbols_per_day"] and d < today}
    nd, nh = len([d for d in dev_days if d in good]), len([d for d in hold_days if d in good])
    why = []
    if hold_days[-1] >= today:
        why.append(f"hold-out is not over: UTC day {hold_days[-1]} is not complete (today is {today})")
    if nd < sp["min_dev_days"]:
        why.append(f"dev has {nd} usable days, needs {sp['min_dev_days']}")
    if nh < sp["min_holdout_days"]:
        why.append(f"hold-out has {nh} usable days, needs {sp['min_holdout_days']}")
    if nd + nh < sp["min_total_days"]:
        why.append(f"{nd + nh} usable days in all, needs {sp['min_total_days']}")
    bd, bh = nd + len([d for d in dev_days if d >= today]), nh + len([d for d in hold_days if d >= today])
    lost = [f"{name} at best, needs {need}" for name, n, need in (
        (f"dev can reach {bd} usable days", bd, sp["min_dev_days"]), (f"hold-out can reach {bh} usable days", bh, sp["min_holdout_days"]),
        (f"{bd + bh} usable days in all", bd + bh, sp["min_total_days"])) if n < need]
    return {"ready": not why, "why": why, "dev_days": nd, "holdout_days": nh,
            "best_case": {"dev_days": bd, "holdout_days": bh}, "out_of_reach": lost, "usable": {str(d): cov[d] for d in sorted(cov)},
            "dev_missing": [str(d) for d in dev_days if d not in good], "holdout_missing": [str(d) for d in hold_days if d not in good]}


def require_ready(rd):
    if rd["ready"]:
        return
    msg = "not ready: " + "; ".join(rd["why"])
    if rd["out_of_reach"]:
        msg += (". Waiting does not help: " + "; ".join(rd["out_of_reach"])
                + ". Only an amendment that moves the split, committed before any hold-out read, does (README)")
    raise HarnessError(msg)


# -- running ------------------------------------------------------------------------------------------------------------

def _prebuild(args):
    symbol, start, end, root, cache = args
    h01v2.HYPOTHESIS.load(None, h01v2.VENUE, symbol, start, end, root=root, cache=cache)
    return symbol, str(start)


def prebuild(tasks, root, cache, jobs):
    """Fill the per-symbol-day cache (the slow part: rebuilding the book from the files), `jobs` processes at a time."""
    todo = [(s, a, b, root, cache) for s, a, b in tasks if not h01v2.cache_path(s, a, b, cache).exists()]
    if not todo:
        return 0
    if jobs <= 1 or len(todo) == 1:
        for t in todo:
            _prebuild(t)
    else:
        with ProcessPoolExecutor(max_workers=jobs) as ex:
            list(ex.map(_prebuild, todo))
    return len(todo)


def run_sets(spec, sets, day_syms, stage, root, cache, jobs=1, log=print):
    """Trades of every set on every (day, symbol): a DataFrame with `set`, `day`, `symbol` and the engine's columns, plus counters."""
    sp = split_of(spec)
    tasks = []
    for day, syms in day_syms:
        a, b = window_of(day)
        guard_window(stage, a, b, sp)
        tasks += [(s, a, b) for s in syms]
    n = prebuild(tasks, root, cache, jobs)
    log(f"  book rebuilt for {n} instrument-days ({len(tasks) - n} from cache)")
    frames, counters = [], []
    hyp = h01v2.HYPOTHESIS
    for day, syms in day_syms:
        a, b = window_of(day)
        for sym in syms:
            md = hyp.load(None, h01v2.VENUE, sym, a, b, root=root, cache=cache)
            for i, params in enumerate(sets):
                cfg = event.config_from_spec(spec, h01v2.VENUE, sym, params)
                tr, cnt = event.simulate(md, hyp.signals(md, params), cfg)
                counters.append({"set": i, "day": str(day), "symbol": sym, **cnt})
                if not tr.empty:
                    tr = tr.copy()
                    tr.insert(0, "symbol", sym)
                    tr.insert(0, "day", str(day))
                    tr.insert(0, "set", i)
                    frames.append(tr)
    trades = pd.concat(frames, ignore_index=True) if frames else pd.DataFrame(
        columns=["set", "day", "symbol", "net_bps", "gross_bps", "net_usd", "exit_t", "exit_reason"])
    return trades, pd.DataFrame(counters)


def set_table(trades, sets, cnt):
    rows = []
    for i, params in enumerate(sets):
        t = trades[trades["set"] == i]
        x = t["net_bps"].to_numpy(float)
        c = cnt[cnt["set"] == i] if len(cnt) else cnt
        rows.append({"set": i, **params, "signals": int(c["signals"].sum()) if len(c) else 0,
                     "trades": len(t), "mean_net_bps": float(x.mean()) if len(x) else None,
                     "mean_gross_bps": float(t["gross_bps"].mean()) if len(t) else None,
                     "t_stat": (lab_eval._tstat(x) if len(x) >= 2 else None),
                     "win_rate": float((x > 0).mean()) if len(x) else None,
                     "end_exits": int((t["exit_reason"] == "end").sum()) if len(t) else 0})
    return pd.DataFrame(rows)


def objective_rule(spec):
    """(kind, min_n) of the frozen objective; only the t-statistic rule of v1 is supported (and written in the yaml)."""
    kind, n = lab_eval.objective(spec)
    if kind != "tstat":
        raise HarnessError(f"objective {kind!r} is not supported by this harness")
    return kind, max(n, split_of(spec)["min_dev_trades"])


def choose_set(spec, trades, sets):
    train = [(i, None, trades.loc[trades["set"] == i, "net_bps"].to_numpy(float)) for i in range(len(sets))]
    return lab_eval.choose(objective_rule(spec), train)


def clean(v):
    if isinstance(v, dict):
        return {k: clean(x) for k, x in v.items()}
    if isinstance(v, (list, tuple)):
        return [clean(x) for x in v]
    if isinstance(v, (np.integer,)):
        return int(v)
    if isinstance(v, (float, np.floating)):
        return None if not math.isfinite(float(v)) else float(v)
    return v


def git(*args):
    try:
        return subprocess.run(["git", *args], capture_output=True, text=True, cwd=REPO, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def provenance(spec):
    return {"spec_hash": registry.spec_hash(spec), "commit": git("rev-parse", "HEAD"),
            "dirty": bool(git("status", "--porcelain", "--", "research/f4_18", "research/lab")),
            "frozen_problems": verify(), "frozen_files": freeze_lines(),
            "run_at": datetime.now(timezone.utc).isoformat(timespec="seconds")}


def hold_stats(spec, trades, sets_idx, dev_sharpes, hours):
    """Verdict inputs of the one hold-out run (the chosen set): retail mean with a moving-block bootstrap CI, gross,
    vip3 beside, power, an approximate DSR. The official verdict is `python -m lab eval` / `board` (README)."""
    sp = split_of(spec)
    x = trades["net_bps"].to_numpy(float)
    seed = lab_eval.seed_of(spec["id"], spec["version"])
    mean, lo, hi, p = lab_eval.mean_ci(x, seed)
    n = len(x)
    gross = float(trades["gross_bps"].mean()) if n else None
    hr = event.hourly(trades, *hours, notional=float(spec["engine"]["deposit_usd"]["value"]) if isinstance(
        spec["engine"].get("deposit_usd"), dict) else event.Config.deposit_usd)
    d, var = lab_eval.dsr(hr.to_numpy(), spec["family_trials"]["expected"], dev_sharpes)
    mde = None
    if n >= 3 and np.std(x, ddof=1) > 0:
        mde = float(lab_eval.mde_mean(float(np.std(x, ddof=1)), n))
    reasons = []
    if n < sp["min_holdout_trades"]:
        reasons.append(f"{n} hold-out trades < {sp['min_holdout_trades']}: no evidence, too few trades")
    if gross is not None and gross <= 0:
        reasons.append("gross mean <= 0: kill rule, no fee tier saves it")
    if lo is None:
        reasons.append("no confidence interval (fewer than 2 trades or no variance)")
    elif lo <= 0:
        reasons.append("retail CI covers 0")
    if d is None or d < lab_eval.DSR_MIN:
        reasons.append(f"DSR {d if d is None else round(d, 3)} < {lab_eval.DSR_MIN} (approximate, see README)")
    verdict = "no evidence"
    if hi is not None and hi < 0:
        verdict = "negative"
    elif not reasons:
        verdict = "evidence (provisional: confirm with `python -m lab eval H01 --version 2`)"
    return clean({"trades": n, "mean_net_bps_retail": mean, "ci_lo": lo, "ci_hi": hi, "p_one_sided": p, "mean_gross_bps": gross,
                  "mean_net_bps_vip3": float(trades["net_bps_vip3"].mean()) if n and "net_bps_vip3" in trades else None,
                  "mde_bps_80pct_power": mde, "dsr_approx": d, "dsr_trial_variance": var, "verdict": verdict, "reasons": reasons})


# -- stages -------------------------------------------------------------------------------------------------------------

def dev_days(spec, root, until=None, dry=False):
    """[(day, [symbols])] of the dev part with data. A dry run stops before `until` (default: today, so only complete days)."""
    sp = split_of(spec)
    cap = sp["dev_to"] if not dry else min(sp["dev_to"], until or datetime.now(timezone.utc).date())
    days = days_between(sp["dev_from"], cap)
    cov = usable_symbol_days(spec, root, only=set(days), min_hours=sp["dry_run_min_hours"] if dry else None)
    return [(d, cov[d]) for d in days if d in cov and len(cov[d]) >= (1 if dry else sp["min_symbols_per_day"])], days


def stage_dev(spec, root, out=OUT, cache=None, jobs=4, dry=False, until=None, log=print):
    sp = split_of(spec)
    sets = param_sets(spec)
    day_syms, days = dev_days(spec, root, until, dry)
    stage = "dry-run" if dry else "dev"
    od = Path(out) / ("dry_run" if dry else "dev")
    od.mkdir(parents=True, exist_ok=True)
    if not day_syms:
        raise HarnessError("no usable dev data")
    log(f"{stage.upper()}: {len(day_syms)} days {day_syms[0][0]}..{day_syms[-1][0]}, {sum(len(s) for _, s in day_syms)} instrument-days, {len(sets)} sets")
    trades, cnt = run_sets(spec, sets, day_syms, stage, root, cache, jobs, log)
    table = set_table(trades, sets, cnt)
    pick = choose_set(spec, trades, sets)
    trades.to_csv(od / "dev_trades.csv", index=False)
    table.to_csv(od / "dev_sets.csv", index=False)
    cnt.to_csv(od / "dev_counters.csv", index=False)
    shs = [lab_eval._sharpe(event.hourly(trades[trades["set"] == i], *window_of_range(day_syms), notional=16000.0).to_numpy())
           for i in range(len(sets))]
    res = {"stage": stage, "dry_run": dry, "days": [str(d) for d, _ in day_syms], "split_dev_days": len(days),
           "instrument_days": {str(d): s for d, s in day_syms}, "sets": sets, "chosen_index": pick,
           "chosen_params": sets[pick] if pick is not None else None, "trial_sharpes": shs,
           "provenance": provenance(spec)}
    (od / ("dry_run.json" if dry else "choice.json")).write_text(json.dumps(clean(res), indent=1), encoding="utf-8")
    report = render_report(spec, res, table, None, trades)
    (od / "REPORT.md").write_text(report, encoding="utf-8")
    log(f"  chosen set: {pick if pick is None else (pick, sets[pick])}; report {od / 'REPORT.md'}")
    return res, table


def window_of_range(day_syms):
    return window_of(day_syms[0][0])[0], window_of(day_syms[-1][0])[1]


def stage_holdout(spec, root, out=OUT, cache=None, jobs=4, log=print):
    sp = split_of(spec)
    od = Path(out) / "holdout"
    if (od / "done.json").exists():
        raise HarnessError(f"the hold-out was already read ({od / 'done.json'}); it is read once. A new look needs a new version with its own split")
    choice_path = Path(out) / "dev" / "choice.json"
    if not choice_path.exists():
        raise HarnessError("no dev choice: run the dev stage first (a dry run does not write one)")
    ch = json.loads(choice_path.read_text(encoding="utf-8"))
    if ch["provenance"]["spec_hash"] != registry.spec_hash(spec):
        raise HarnessError("the dev choice was made with a different spec")
    if ch["chosen_index"] is None:
        raise HarnessError(f"no set reached {objective_rule(spec)[1]} dev trades: nothing chosen, the hold-out stays unseen (kill rule)")
    sets = param_sets(spec)
    pick = ch["chosen_index"]
    cov = usable_symbol_days(spec, root, only=set(days_between(sp["holdout_from"], sp["holdout_to"])))
    day_syms = [(d, cov[d]) for d in days_between(sp["holdout_from"], sp["holdout_to"]) if d in cov and len(cov[d]) >= sp["min_symbols_per_day"]]
    if not day_syms:
        raise HarnessError("no usable hold-out data")
    od.mkdir(parents=True, exist_ok=True)
    (od / "started.json").write_text(json.dumps({"at": datetime.now(timezone.utc).isoformat(), "set": pick}), encoding="utf-8")
    log(f"HOLD-OUT: set {pick} {sets[pick]}, {len(day_syms)} days {day_syms[0][0]}..{day_syms[-1][0]}")
    trades, cnt = run_sets(spec, [sets[pick]], day_syms, "holdout", root, cache, jobs, log)
    trades["set"] = pick
    stats = hold_stats(spec, trades, pick, ch["trial_sharpes"], window_of_range(day_syms))
    per_sym = (trades.groupby("symbol")["net_bps"].agg(["count", "mean"]).reset_index().to_dict("records") if len(trades) else [])
    res = {"stage": "holdout", "set": pick, "params": sets[pick], "days": [str(d) for d, _ in day_syms],
           "instrument_days": {str(d): s for d, s in day_syms}, "stats": stats, "per_symbol": clean(per_sym),
           "exit_reasons": ({k: int(v) for k, v in trades["exit_reason"].value_counts().items()} if len(trades) else {}),
           "counters": clean(cnt.drop(columns=["set", "day", "symbol"]).sum().to_dict()) if len(cnt) else {},
           "provenance": provenance(spec)}
    trades.to_csv(od / "holdout_trades.csv", index=False)
    (od / "done.json").write_text(json.dumps(clean(res), indent=1), encoding="utf-8")
    table = pd.read_csv(Path(out) / "dev" / "dev_sets.csv")
    (od / "REPORT.md").write_text(render_report(spec, ch, table, res, trades), encoding="utf-8")
    log(f"  verdict: {stats['verdict']}; report {od / 'REPORT.md'}")
    return res


def run_all(spec, root, out=OUT, cache=None, jobs=4, log=print):
    bad = verify()
    if bad:
        raise HarnessError("config is not frozen: " + "; ".join(bad))
    require_ready(readiness(spec, root))
    stage_dev(spec, root, out, cache, jobs, log=log)
    return stage_holdout(spec, root, out, cache, jobs, log=log)


# -- report --------------------------------------------------------------------------------------------------------------

def _f(v, fmt="{:+.2f}"):
    return "-" if v is None or (isinstance(v, float) and not math.isfinite(v)) else fmt.format(v)


def render_report(spec, dev, table, hold, trades):
    dry = bool(dev.get("dry_run"))
    pv = (hold or dev)["provenance"]
    L = []
    if dry:
        L += ["# DRY RUN - NOT A VERDICT", "",
              "> Pipeline check on the dev days recorded so far, clamped inside the dev part. The hold-out was not read and no set",
              "> was registered or chosen for it. Numbers below are descriptive; they are not evidence and not a result of F4-18.", ""]
    else:
        L += ["# H01 v2 - density bounce on perps deep book (F4-18)", ""]
    L += [f"spec hash `{pv['spec_hash'][:12]}` - commit `{(pv['commit'] or '?')[:10]}`{' (dirty)' if pv['dirty'] else ''} - run {pv['run_at']}",
          f"frozen-file problems: {pv['frozen_problems'] or 'none'}", "",
          f"## Dev ({len(dev['days'])} days: {dev['days'][0]} .. {dev['days'][-1]})", "",
          "| set | entry_offset | target | k x vol5m | signals | trades | net bps | gross bps | t | win | end exits |", "|---|---|---|---|---|---|---|---|---|---|---|"]
    for r in table.to_dict("records"):
        L.append(f"| {r['set']} | {r['entry_offset_bps']} | {r['target_bps']} | {r['density_min_x_vol5m']} | {r['signals']} | {r['trades']} | "
                 f"{_f(r['mean_net_bps'])} | {_f(r['mean_gross_bps'])} | {_f(r['t_stat'], '{:.2f}')} | {_f(r['win_rate'], '{:.0%}')} | {r['end_exits']} |")
    L += ["", f"chosen on dev by the frozen objective: **{dev['chosen_params'] if dev['chosen_index'] is not None else 'none (no set has enough dev trades)'}**", ""]
    if hold:
        s = hold["stats"]
        L += [f"## Hold-out ({len(hold['days'])} days: {hold['days'][0]} .. {hold['days'][-1]}), set {hold['set']}, read once", "",
              f"- trades: **{s['trades']}**", f"- mean net bps (retail): **{_f(s['mean_net_bps_retail'])}**, 95 % CI [{_f(s['ci_lo'])}, {_f(s['ci_hi'])}], one-sided p {_f(s['p_one_sided'], '{:.3f}')}",
              f"- mean gross bps: {_f(s['mean_gross_bps'])}; vip3 beside (never the verdict): {_f(s['mean_net_bps_vip3'])}",
              f"- smallest detectable mean (80 % power): {_f(s['mde_bps_80pct_power'], '{:.2f}')} bps; DSR (approximate): {_f(s['dsr_approx'], '{:.3f}')}",
              f"- exit reasons: {hold['exit_reasons']}", f"- per symbol: {hold['per_symbol']}", "",
              f"**Verdict: {s['verdict']}**", ""]
        L += [f"- {r}" for r in s["reasons"]] + [""]
    else:
        L += ["## Hold-out", "", "not read.", ""]
    L += ["## Caveats", "",
          "- Trades are cut at UTC midnight (a trade open at day end closes at the last print: `end` exits, counted above), as in the lab's day folds.",
          "- Funding left out (see the spec). One clip instead of two (engine interface), as in v1.",
          "- Rule 1: no queue position, fills need a trade-through. Rule 4: eaten vs pulled read from 100 ms diffs vs prints.",
          "- The official verdict and the board row come from `python -m lab eval H01 --version 2` after recording (README).", ""]
    return "\n".join(L)
