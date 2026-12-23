"""DCA-01 driver (PREREG "Procedure"). Bars come from the store named by LAB_DATA_DSN (read-only session).

  python -m dca_01.run freeze   # hashes of the pre-registration, the code and the data -> FROZEN.json; runs no strategy
  python -m dca_01.run run      # checks the hashes, then everything once -> results/*.csv, results/verdict.json
"""
import hashlib
import json
import os
import sys
import time
from concurrent.futures import ProcessPoolExecutor
from dataclasses import dataclass
from pathlib import Path

import numpy as np
import pandas as pd

from dca_01 import engine as E
from dca_01 import signals as S
from lab.validation.bootstrap import block_bootstrap_ci

HERE = Path(__file__).resolve().parent
RESULTS = HERE / "results"
CODE = ["PREREG.md", "coins.csv", "data.py", "engine.py", "run.py", "signals.py", "../lab/data/bars.py",
        "../lab/validation/bootstrap.py"]
VERSIONS = ("P", "N1", "N2")
MAIN = [(v, unit, None) for v in VERSIONS for unit in (False, True)]
BESIDE = [("P", unit, tp) for unit in (False, True) for tp in ("z", "ma")]
PERIODS = {"train": ("2018-07", "2021-12"), "test": ("2022-01", "2026-11")}  # first month, last month with a value
MIN_CONTRIBUTIONS = 3
ALPHA = 0.05 / len(VERSIONS)
MIN_GAIN = 0.01


@dataclass(frozen=True)
class Config:
    seeds: int = 200
    paths: int = 500
    chunk: int = 25          # paths or seeds per task
    block_days: int = 180
    block_starts: int = 12
    workers: int = 5
    months: int = 24


def label(variant):
    v, unit, tp = variant
    return f"{v} {'vol units' if unit else 'as written'}" + (f" + TP {tp}" if tp else "")


def strategy(variant, ind):
    v, unit, tp = variant
    return E.P(ind[unit], tp) if v == "P" else E.Smart((S.n1 if v == "N1" else S.n2)(ind[unit]))


def both_units(close, k):
    return {unit: S.indicators(close, k, unit) for unit in (False, True)}


def accounts(mkt, days, first, last, months):
    """One account per coin and start month whose `months` months end by the month `last`; at least 3 contributions."""
    ms = pd.period_range(first, last, freq="M")
    col, start, end = [], [], []
    bars_before = np.cumsum(~np.isnan(mkt.close), axis=0)
    at = {d: i for i, d in enumerate(days.tz_localize(None))}
    for m in ms[: max(0, len(ms) - months + 1)]:
        s, e = at[m.start_time], at[(m + months - 1).end_time.normalize()]
        for c in range(mkt.close.shape[1]):
            paid = mkt.month_start[s : min(e, mkt.last_bar[c]) + 1].sum()
            if bars_before[s - 1, c] >= 2 and paid >= MIN_CONTRIBUTIONS:
                col.append(c), start.append(s), end.append(e)
    return E.Accounts(np.array(col), np.array(start), np.array(end))


def irr(value, months):
    """Annualised money-weighted return of equal monthly payments, by bisection on the monthly rate."""
    lo, hi = np.full(len(value), -0.99), np.full(len(value), 2.0)
    for _ in range(60):
        r = (lo + hi) / 2
        fv = np.where(np.abs(r) < 1e-12, months, (1 + r) * ((1 + r) ** months - 1) / np.where(np.abs(r) < 1e-12, 1, r))
        lo, hi = np.where(fv * E.MONTHLY < value, r, lo), np.where(fv * E.MONTHLY < value, hi, r)
    return (1 + (lo + hi) / 2) ** 12 - 1


def by_start(d, acc):
    return pd.Series(d).groupby(acc.start).mean().to_numpy()


def ci_starts(d, acc, cfg):
    m = by_start(d, acc)
    return block_bootstrap_ci(m, min(cfg.block_starts, len(m)), 4000, 0.05, seed=1) if len(m) > 1 else (np.nan, np.nan)


# --- tasks of the worker processes -----------------------------------------------------------------------------------------

def random_task(args):
    """G of `n` seeds of the random-day control."""
    mkt, k, variant, acc, plan, pv, seed, n = args
    strat = strategy(variant, {variant[1]: S.indicators(mkt.close, k, variant[1])})
    end = np.minimum(acc.end, mkt.last_bar[acc.col])
    rng = np.random.default_rng([seed, 101])
    plans = np.concatenate([E.random_plan(plan, acc, end, rng) for _ in range(n)], axis=1)
    r = E.simulate(mkt, acc.repeat(n), E.RandomDays(strat, plans))
    return ((r.value - np.tile(pv, n)) / r.contributed).reshape(n, -1).mean(axis=1), r.ledger_error


def resample(mkt, t0, block, n, rng):
    """`n` markets: history before t0, then blocks of joint daily moves of [t0, T) (circular). Columns: path x coin."""
    T, k = mkt.close.shape
    L = T - t0
    gap = np.log(mkt.open[t0:] / mkt.close[t0 - 1 : T - 1])
    body = np.log(mkt.close[t0:] / mkt.open[t0:])
    starts = rng.integers(0, L, (n, -(-L // block)))
    idx = ((starts[:, :, None] + np.arange(block)) % L).reshape(n, -1)[:, :L]  # [n, L]
    g, b = gap[idx].transpose(1, 0, 2).reshape(L, n * k), body[idx].transpose(1, 0, 2).reshape(L, n * k)
    last = np.log(np.tile(mkt.close[t0 - 1], n))
    close = np.exp(last + np.cumsum(g + b, axis=0))
    open_ = close / np.exp(b)
    return E.Market(np.vstack([np.tile(mkt.open[:t0], n), open_]), np.vstack([np.tile(mkt.close[:t0], n), close]), mkt.month_start)


def path_task(args):
    """[n, main variants, (G, G against constant cash)] on `n` resampled markets."""
    mkt, t0, one, cash, seed, n, block = args
    k = mkt.close.shape[1]
    m = resample(mkt, t0, block, n, np.random.default_rng([seed, 202]))
    acc = E.Accounts(np.concatenate([one.col + p * k for p in range(n)]), np.tile(one.start, n), np.tile(one.end, n))
    pv, paid = E.plain_value(m, acc)
    ind = both_units(m.close, k)
    out = np.empty((n, len(MAIN), 2))
    for j, variant in enumerate(MAIN):
        v = E.simulate(m, acc, strategy(variant, ind)).value
        flat = (1 - cash[j]) * pv + cash[j] * paid
        for q, base in enumerate((pv, flat)):
            out[:, j, q] = ((v - base) / paid).reshape(n, -1).mean(axis=1)
    return out


def chunks(total, size):
    return [min(size, total - a) for a in range(0, total, size)]


# --- evaluation ----------------------------------------------------------------------------------------------------------

def summary(variant, period, r, plain, acc, cfg):
    d = (r.value - plain.value) / r.contributed
    lo, hi = ci_starts(d, acc, cfg)
    ratio = np.log(r.value / plain.value)
    return d, {"variant": label(variant), "period": period, "accounts": len(acc), "G": d.mean(), "G_lo_starts": lo,
               "G_hi_starts": hi, "median_d": np.median(d), "share_d_pos": (d > 0).mean(), "mean_log_ratio": ratio.mean(),
               "mwr_median": np.median(irr(r.value, r.months)), "mwr_plain_median": np.median(irr(plain.value, plain.months)),
               "shortfall_mean": r.shortfall.mean(), "shortfall_plain_mean": plain.shortfall.mean(),
               "cash_share": r.cash_share.mean(), "cash_days": r.cash_days.mean(), "reserve_buys": r.buys.mean(),
               "costs_per_dollar": (r.costs / r.contributed).mean(), "value_per_dollar": (r.value / r.contributed).mean(),
               "plain_value_per_dollar": (plain.value / plain.contributed).mean(), "ledger_error": r.ledger_error}


def evaluate(mkt, days, syms, periods, cfg):
    """Everything of PREREG on one market. Returns {name: DataFrame} and the verdict."""
    k = len(syms)
    ind = both_units(mkt.close, k)
    rows, coins, starts, cash, jobs = [], [], [], {}, []
    with ProcessPoolExecutor(cfg.workers) as pool:
        for period, (first, last) in periods.items():
            acc = accounts(mkt, days, first, last, cfg.months)
            plain, paid = E.simulate(mkt, acc, E.Plain(), record=True), E.money_in(mkt, acc)
            for variant in MAIN + BESIDE:
                r = E.simulate(mkt, acc, strategy(variant, ind), record=True)
                d, row = summary(variant, period, r, plain, acc, cfg)
                c = E.constant_cash_share(plain, paid, r.cash_share)
                flat = E.simulate(mkt, acc, E.ConstantCash(c))
                timing = (r.value - flat.value) / r.contributed
                lo, hi = ci_starts(timing, acc, cfg)
                row |= {"cash_c": c.mean(), "G_constant_cash": ((flat.value - plain.value) / r.contributed).mean(),
                        "timing": timing.mean(), "timing_lo_starts": lo, "timing_hi_starts": hi}
                rows.append(row)
                cash[period, variant] = c.mean()
                coins.append(pd.DataFrame({"coin": np.array(syms)[acc.col], "d": d, "timing": timing})
                             .groupby("coin", sort=False).agg(accounts=("d", "size"), d=("d", "mean"), timing=("timing", "mean"))
                             .reset_index().assign(variant=label(variant), period=period))
                starts.append(pd.DataFrame({"start": days[np.unique(acc.start)].strftime("%Y-%m"), "d": by_start(d, acc),
                                            "timing": by_start(timing, acc), "variant": label(variant), "period": period}))
                if variant in MAIN:
                    for j, n in enumerate(chunks(cfg.seeds, cfg.chunk)):
                        args = (mkt, k, variant, acc, r.plan, plain.value, j, n)
                        jobs.append((period, variant, pool.submit(random_task, args)))
        # resampled markets of the test period, coins alive to its end
        first, last = periods["test"]
        full = np.flatnonzero(mkt.last_bar == len(days) - 1)
        sub = E.Market(mkt.open[:, full], mkt.close[:, full], mkt.month_start)
        t0 = days.get_loc(pd.Timestamp(first + "-01", tz="UTC"))
        one = accounts(sub, days, first, last, cfg.months)
        c = [cash["test", v] for v in MAIN]
        paths = [pool.submit(path_task, (sub, t0, one, c, j, n, cfg.block_days)) for j, n in enumerate(chunks(cfg.paths, cfg.chunk))]
        rand = {}
        for period, variant, job in jobs:
            rand.setdefault((period, label(variant)), []).append(job.result()[0])
        G = np.concatenate([p.result() for p in paths])
    table = pd.DataFrame(rows).set_index(["period", "variant"])
    for key, parts in rand.items():
        g = np.concatenate(parts)
        table.loc[key, ["G_random_median", "G_random_p95"]] = np.median(g), np.percentile(g, 95)
        table.loc[key, "beats_random_share"] = (g < table.loc[key, "G"]).mean()
    for j, variant in enumerate(MAIN):
        q = [100 * ALPHA / 2, 2.5, 50, 97.5, 100 * (1 - ALPHA / 2)]
        for name, x in (("G", G[:, j, 0]), ("timing", G[:, j, 1])):
            table.loc[("test", label(variant)), [f"{name}_paths_{s}" for s in ("lo98", "lo95", "median", "hi95", "hi98")]] = np.percentile(x, q)
    coin_table = pd.concat(coins, ignore_index=True)
    sens = sensitivities(mkt, days, periods, ind, cfg.months)
    out = {"trials": table.reset_index(), "coins": coin_table, "starts": pd.concat(starts, ignore_index=True),
           "sensitivity": sens, "long_accounts": long_accounts(mkt, days, syms, periods["test"], ind)}
    return out, verdict(table, coin_table) | {"resampled_coins": [syms[i] for i in full]}


def sensitivities(mkt, days, periods, ind, usual):
    rows = []
    cases = [("base", {}, usual), ("cash earns 4 %/yr", {"apr": 0.04}, usual), ("slippage 30 bps", {"slip": 0.003}, usual),
             ("12-month accounts", {}, 12), ("36-month accounts", {}, 36), ("starting capital 100 x", {"lump": 100.0}, usual)]
    for period, (first, last) in periods.items():
        for name, kw, months in cases:
            acc = accounts(mkt, days, first, last, months)
            if not len(acc):
                continue
            plain = E.simulate(mkt, acc, E.Plain(), **{x: y for x, y in kw.items() if x != "apr"})
            for variant in MAIN:
                if "lump" in kw and variant[0] != "P":
                    continue
                r = E.simulate(mkt, acc, strategy(variant, ind), **kw)
                rows.append({"period": period, "case": name, "variant": label(variant), "accounts": len(acc),
                             "G": ((r.value - plain.value) / r.contributed).mean(), "cash_share": r.cash_share.mean()})
    return pd.DataFrame(rows)


def long_accounts(mkt, days, syms, period, ind):
    months = len(pd.period_range(*period, freq="M"))
    acc = accounts(mkt, days, *period, months)
    plain = E.simulate(mkt, acc, E.Plain())
    out = pd.DataFrame({"coin": np.array(syms)[acc.col], "months": plain.months, "plain_value_per_dollar": plain.value / plain.contributed})
    for variant in MAIN + BESIDE:
        out[label(variant)] = (E.simulate(mkt, acc, strategy(variant, ind)).value - plain.value) / plain.contributed
    return out


def verdict(table, coins):
    """PREREG "Verdict"; `table` is indexed by (period, variant)."""
    res = {}
    for v in VERSIONS:
        names = [label(x) for x in MAIN if x[0] == v]
        pick = max(names, key=lambda n: table.loc[("train", n), "G"])
        tr, te = table.loc[("train", pick)], table.loc[("test", pick)]
        c = coins[(coins["period"] == "test") & (coins["variant"] == pick)]
        checks = {"G at least +1 cent": te["G"] >= MIN_GAIN, "interval above 0": te["G_paths_lo98"] > 0,
                  "above 95 % of random days": te["G"] > te["G_random_p95"],
                  "above constant cash": te["G"] > te["G_constant_cash"],
                  "positive on 2/3 of the coins": (c["d"] > 0).mean() >= 2 / 3}
        if all(checks.values()):
            answer = "yes"
        elif (te["G"] <= 0 and tr["G"] <= 0) or te["G_paths_hi98"] < MIN_GAIN:
            answer = "no"
        else:
            answer = "not enough evidence"
        res[v] = {"variant": pick, "answer": answer, "G_train": float(tr["G"]), "G_test": float(te["G"]),
                  "interval": [float(te["G_paths_lo98"]), float(te["G_paths_hi98"])],
                  "coins_positive": float((c["d"] > 0).mean()), "checks": {a: bool(b) for a, b in checks.items()}}
    answers = [r["answer"] for r in res.values()]
    total = "yes" if "yes" in answers else "no" if set(answers) == {"no"} else "not enough evidence"
    return {"answer": total, "versions": res}


# --- freeze and run ------------------------------------------------------------------------------------------------------

def file_hash(path):
    return hashlib.sha256(path.read_bytes().replace(b"\r\n", b"\n")).hexdigest()


def state():
    if not os.environ.get("LAB_DATA_DSN"):
        raise SystemExit("set LAB_DATA_DSN: this study never falls back to the live database")
    from dca_01 import data
    mkt, days, syms, hashes, filled = data.load()
    bars_n = (~np.isnan(mkt.close)).sum(axis=0)
    span = {s: [str(days[np.flatnonzero(~np.isnan(mkt.close[:, i]))[0]].date()), str(days[mkt.last_bar[i]].date()), int(bars_n[i]),
                filled[s]] for i, s in enumerate(syms)}
    frozen = {"files": {f: file_hash(HERE / f) for f in CODE}, "bars": hashes, "span_first_last_days_filled": span}
    return frozen, mkt, days, syms


def freeze():
    frozen, *_ = state()
    text = json.dumps({"frozen_at": pd.Timestamp.now(tz="UTC").isoformat(timespec="seconds"), **frozen}, indent=1)
    (HERE / "FROZEN.json").write_text(text + "\n", encoding="utf-8", newline="\n")
    print(text)


def run():
    frozen, mkt, days, syms = state()
    want = json.loads((HERE / "FROZEN.json").read_text(encoding="utf-8"))
    bad = [f"{k}: {n}" for k in ("files", "bars") for n in want[k] if want[k][n] != frozen[k].get(n)]
    if bad or set(want["bars"]) != set(frozen["bars"]):
        raise SystemExit(f"not the frozen study: {bad}")
    t = time.time()
    out, answer = evaluate(mkt, days, syms, PERIODS, Config())
    RESULTS.mkdir(exist_ok=True)
    for name, df in out.items():
        df.to_csv(RESULTS / f"{name}.csv", index=False, float_format="%.6g", lineterminator="\n")
    answer |= {"run_at": pd.Timestamp.now(tz="UTC").isoformat(timespec="seconds"), "seconds": round(time.time() - t)}
    (RESULTS / "verdict.json").write_text(json.dumps(answer, indent=1) + "\n", encoding="utf-8", newline="\n")
    print(json.dumps(answer, indent=1))


if __name__ == "__main__":
    {"freeze": freeze, "run": run}[sys.argv[1]]()
