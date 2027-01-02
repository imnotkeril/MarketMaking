"""`python -m lab eval <H> [--version N] [--dry-run] [--no-data]`: evaluate one registered hypothesis from its `lab_runs`
and write `lab_results` (F4-06, plan Phase F4 "Walk-forward" and "Verdict rule").

Input: every `lab_runs` row of the hypothesis version (all statuses; failed and aborted runs count as trials, never as data).
Only `ok` runs whose window lies inside one UTC day are data (a fold = one UTC day, the plan's "folds by UTC day"); a run
spanning several days cannot be cut into train and test and is listed in `ignored_runs`. Re-runs of the same (params, window)
use the newest `ok` row.

Walk-forward (forward only, `lab.validation.purged_walk_forward` on the hour grid of the data):
- test parts = whole UTC days, oldest first; train = every hour before the test day minus the purge, purge =
  max(feature window - 1 min, max hold) from the spec's `horizon`, rounded up to hours; embargo 1 h (no effect forward only,
  recorded). Train trades come only from runs whose window ends at or before the end of the train hours.
- the parameter set of a test day is chosen by the spec's `objective` on the train part only (`choose`); a test-day row is
  never passed to it. Objectives understood: "t-statistic of per-trade net bps ... among sets with >= N train trades" and
  "Sharpe of hourly net P&L"; anything else raises (write the rule here before evaluating such a hypothesis).
- OOS = the chosen set's test days, concatenated. Every statistic below uses OOS rows only, except PBO (whole grid matrix,
  CSCV) and the trial Sharpe variance of DSR (whole sample of every trial of the family).

Statistics (the F4-03 kit, not re-implemented): net bps per trade at the verdict (retail) tier and at the chosen tier with a
moving-block bootstrap 95 % CI and a null-centred one-sided p (H0: mean <= 0); per-hour Sharpe with a block-bootstrap CI;
DSR with the family trial count from the registry and the variance of the family's trial Sharpes (fewer than 2 trial Sharpes:
the null variance 1 / (n - 1)); PBO over the grid (CSCV); BH q across every evaluated hypothesis on the board (this
evaluation re-computes q and the verdict of the other rows too); minimum detectable effect (80 % power, 5 %, two-sided,
AR(1) effective n); forward-since-registration window (OOS rows recorded after `lab_hypotheses.created_at`); forward check
(`forward_check`, AL-07, information only): the OOS trades after registration in consecutive windows of 30 against the interval
of the OOS trades before it, `decay` only when the newest full window lies wholly below that interval; capacity =
traded notional / printed notional of the instruments in the OOS windows (`pf_trades`).

Plugin runs (F4-05 left these to evaluation): each fill of the run's `fills.csv` (under `output_path`) is repriced:
- rule 2, taker fills: valued at the worse of the replay price and the first print of their side at or after the fill
  (`ts_local`, within 5 s; research/f3_plugins/check.py method). The verdict uses repriced values.
- the chosen tier (`beside`, vip3): fee of each fill recomputed at that tier's maker / taker bps, same fills.
Trips (flat to flat, all legs) give the per-trade values: trip net USD in bps of the run deposit (`trade_unit`; the
sample keeps bps of the trip notional, half its turnover). Funding is booked to
the trip open at the time; inventory open at a piece end is one more trip, marked so that the trips of a piece add up to
its marked P&L (`summary.stats.pnl`, repriced; F4-16, review R-01 / R-04). A run whose outputs are missing has no
per-trade series and is flagged `taker_repriced: false`, which caps the verdict at `no evidence`.
Event runs (F4-04) already apply rule 2 and carry per-tier means; the chosen-tier per-trade values are the retail ones
shifted by the run's mean fee difference (per-instrument means weighted by trades).

Bars runs (kind `bars`, `lab.engine.bars`): the same walk-forward and statistics with three differences. A test part = one block
of `walk_forward.test_days`, one run each; other windows are listed in `ignored_runs`. The statistics series is hourly for bars
up to 1h and daily for longer ones (`sharpe_period`; `sharpe_annual` = Sharpe x sqrt(8760 or 365)), marked to market, and the
part of it after a block end (trades still open) is added to the OOS series, never cut. Train trades must also have closed
before the test block. Extra numbers (`metrics.bars`: drawdown, profit factor, win rate, hour / weekday buckets, random-entry
baseline) inform only.
Scans (kind `scan`) are not evaluated: the result holds the family size and the window, the verdict is always `no evidence`.

By market regime (`by_regime`, AL-06; information only): the OOS trades and hours split by the volatility and the trend label
of BTCUSDT 1h at the entry time (`lab.features.regime_label`, known at that time), for every hypothesis the same market.

Verdict (fixed rule, plan F4): `evidence` = retail CI above 0, DSR >= 0.95, PBO <= 0.2 (if a grid was tried), q <= 0.10,
>= 30 OOS trades, engine parity passed (event kind; the record of THIS id@version in `research/lab/parity/result.json`,
written by F4-13, else `pending`; its digest goes to `verdict_inputs.parity_digest`), taker repricing applied (plugin kind) and the gate recorded and passed
by every run, all of one code, with PBO computed if a grid was tried (bars kind); `negative` = CI entirely below 0; otherwise `no evidence`.

Determinism: bootstrap seeds come from the hypothesis id and version; the same runs give the same numbers.
"""
import argparse
import hashlib
import json
import math
import re
import sys
from dataclasses import dataclass, field
from decimal import Decimal
from pathlib import Path

import numpy as np
import pandas as pd

from lab import registry
from lab.features import regime_label
from lab.run import param_sets
from lab.validation import (
    bh_fdr,
    bootstrap_mean_test,
    deflated_sharpe_ratio,
    mde_mean,
    pbo_cscv,
    politis_white_block_length,
    purged_walk_forward,
    sharpe_moments,
)

LAB = Path(__file__).resolve().parent
PARITY_FILE = LAB / "parity" / "result.json"
EMBARGO_H = 1
MIN_TRADES = 30
DSR_MIN = 0.95
PBO_MAX = 0.2
Q_MAX = 0.10
ALPHA = 0.05
POWER = 0.8
N_BOOT = 2000
SAMPLE_TRADES = 50
FORWARD_WINDOW = MIN_TRADES
FORWARD_NOTE = ("information only, no verdict input: out-of-sample trades after registration, in consecutive windows that do"
                " not overlap, against the interval of the out-of-sample trades before it; decay = the newest full window"
                " lies wholly below that interval")
TAKER_PRINT_S = 5
H = pd.Timedelta(hours=1)
DAY = pd.Timedelta(days=1)
SCAN = "scan"
FOLD_IS_OOS = ("is_trades", "is_mean_bps", "oos_trades", "oos_mean_bps", "oos_is_ratio")
IS_OOS_NOTE = ("information only, never a verdict input: mean net bps per trade (verdict tier) of the chosen set on its train"
               " part and on its test part")
EXCURSION_NOTE = ("information only: worst (MAE) and best (MFE) open P&L of the out-of-sample trades between entry and"
                  " exit, bps, before fees and funding")
BY_SET_NOTE = ("information only, not used to choose a set and no verdict input: every parameter set on the same"
               " out-of-sample blocks; picking a row from this table would be choosing on test data")

REGIME_MARKET = {"venue": "binance_usdm", "symbol": "BTCUSDT", "interval": regime_label.INTERVAL}
REGIME_NOTE = ("information only, no verdict input: out-of-sample trades by the market label at their time; trading only in one"
               " regime is a new hypothesis with its own trials")


# -- inputs -----------------------------------------------------------------------------------------------------------

@dataclass
class RunData:
    """One usable `ok` run (one parameter set, one window inside one UTC day), after repricing."""
    start: pd.Timestamp
    end: pd.Timestamp
    hours: pd.Series  # UTC hour -> net bps (retail, repriced), every hour of the window
    trades: np.ndarray  # per-trade net bps, retail (verdict tier)
    trades_chosen: np.ndarray  # same trades at the chosen tier
    traded_usd: float = 0.0  # notional traded (capacity)
    traded_exact: bool = True
    repriced: bool | None = None  # plugin: taker repricing applied; None for event runs
    reprice_bps: float = 0.0  # plugin: mean repricing per trade, bps (<= 0)
    trade_ts: np.ndarray | None = None  # entry (event) / exit (plugin trip) time of each trade, int64 ns UTC, ascending; None = unknown
    symbols: tuple = ()  # instruments the run traded (capacity denominator); () = every instrument of the spec
    sample: list = field(default_factory=list)
    run_id: int | None = None
    exit_ts: np.ndarray | None = None  # bars: exit time of each trade (same order), int64 ns UTC
    metrics: dict | None = None  # bars: the run's own metrics (extra numbers of the result)
    excursions: np.ndarray | None = None  # (trades, 2): MAE, MFE in bps, same order as `trades`; None = run without them


@dataclass(frozen=True)
class Folds:
    """How the time grid is cut: `step` = period of the statistics series, `test` = periods in one test part."""
    step: pd.Timedelta = H
    test: int = 24
    tails: bool = False  # bars: a run's series goes on after its window until its last trade is closed

    @property
    def block(self):
        return self.test * self.step

    def join(self, parts):
        """One series from the runs' series. Where they overlap (a tail over the next block) the P&L is added."""
        return pd.concat(parts).groupby(level=0).sum().sort_index() if self.tails else pd.concat(parts)


def folds_of(spec):
    if spec.get("kind") != "bars":
        return Folds()
    from lab.engine import bars  # noqa: PLC0415

    p = bars.plan(spec)
    return Folds(step=p.period_td, test=p.block // p.period_td, tails=True)


def _ts(t):
    t = pd.Timestamp(t)
    return t.tz_localize("UTC") if t.tzinfo is None else t.tz_convert("UTC")


def hour_series(values, start):
    idx = pd.date_range(_ts(start).floor("h"), periods=len(values), freq="h")
    return pd.Series(np.asarray(values, dtype=float), index=idx)


def tiers(spec):
    """(verdict tier, chosen tier or None) from the spec (`engine.fees` for event, `plugin.fees` for plugin)."""
    fees = ((spec.get("engine") or {}).get("fees") or (spec.get("plugin") or {}).get("fees") or {})
    verdict = fees.get("verdict_tier", "retail")
    beside = [t for t in fees.get("beside") or [] if t != verdict]
    return verdict, (beside[0] if beside else None)


def purge_hours(spec):
    hz = spec.get("horizon") or {}
    mins = max(float(hz.get("feature_window_min") or 0) - 1, float(hz.get("max_hold_min") or 0), 0)
    return math.ceil(mins / 60)


def objective(spec):
    """('tstat', min_train_trades) or ('sharpe_hourly', 0), parsed from the registered objective text."""
    text = " ".join(str(spec.get("objective", "")).split()).lower()
    if "t-statistic" in text and "per-trade" in text:
        n = 0
        if ">=" in text:
            tail = text.split(">=", 1)[1].split()
            n = int(tail[0]) if tail and tail[0].isdigit() else 0
        return "tstat", n
    if spec.get("kind") == "bars" and "sharpe of" in text:  # the text must name the series the statistics use
        unit = "hourly" if folds_of(spec).step == H else "daily"
        if f"sharpe of {unit}" in text:
            return f"sharpe_{unit}", 0
    elif "sharpe of hourly" in text:
        return "sharpe_hourly", 0
    raise ValueError(f"{spec.get('id')}: objective not understood by lab.eval: {spec.get('objective')!r}")


def _excursions(m, n):
    """The stored (MAE, MFE) of every trade of a run, or None (runs written before the engines had them)."""
    a, b = m.get("per_trade_mae_bps"), m.get("per_trade_mfe_bps")
    if a is None or b is None or not len(a) == len(b) == n:
        return None
    return np.column_stack([np.asarray(a, dtype=float), np.asarray(b, dtype=float)]).reshape(n, 2)


def event_run_data(run, chosen_tier, verdict_tier="retail"):
    m = run["metrics"]
    start, end = _ts(run["window_start"]), _ts(run["window_end"])
    trades = np.asarray(m.get("per_trade_net_bps") or [], dtype=float)
    delta = 0.0
    if chosen_tier and len(trades):
        num = den = 0.0
        for im in (m.get("instruments") or {}).values():
            n = im.get("trades") or 0
            ret = im.get(f"mean_net_bps_{verdict_tier}")
            ch = im.get(f"mean_net_bps_{chosen_tier}")
            if n and ret is not None and ch is not None:
                num += n * (ch - ret)
                den += n
        delta = num / den if den else 0.0
    notional = float(m.get("notional_usd") or 0)
    traded, exact, ts = 2 * notional * len(trades), False, None
    exc = _excursions(m, len(trades))
    df = _event_trades(run, trades)
    if df is not None:  # the engine's own trade file: entry times (R-17 / R-13) and the real notional (R-10)
        ts = pd.to_datetime(df["entry_t"], utc=True).astype("datetime64[ns, UTC]").astype("int64").to_numpy()
        order = np.argsort(ts, kind="mergesort")
        trades, ts = trades[order], ts[order]
        exc = None if exc is None else exc[order]
        traded, exact = 2 * float((df["qty"] * df["entry_px"]).sum()), True
    syms = tuple(sorted(k.split(":")[-1] for k, im in (m.get("instruments") or {}).items() if im.get("trades")))
    return RunData(start, end, hour_series(m.get("per_hour_net_bps") or [], start), trades, trades + delta,
                   traded_usd=traded, traded_exact=exact, run_id=run.get("id"), sample=_event_sample(run),
                   trade_ts=ts, symbols=syms, excursions=exc)


def bars_run_data(run, chosen_tier):
    """A bars run, from its metrics alone: series, trades and their times are all stored there."""
    m = run["metrics"]
    start, end = _ts(run["window_start"]), _ts(run["window_end"])
    freq = {"hour": H, "day": DAY}[m["series_period"]]
    vals = np.asarray(m.get("per_period_net_bps") or [], dtype=float)
    ser = pd.Series(vals, index=pd.date_range(start.floor(freq), periods=len(vals), freq=freq))
    trades = np.asarray(m.get("per_trade_net_bps") or [], dtype=float)
    chosen = np.asarray(m.get(f"per_trade_net_bps_{chosen_tier}") or [], dtype=float) if chosen_tier else trades
    t_in, t_out = (np.asarray(m.get(k) or [], dtype=np.int64) * 10**9 for k in ("per_trade_entry", "per_trade_exit"))
    if not len(trades) == len(chosen) == len(t_in) == len(t_out):
        raise ValueError(f"run {run.get('id')}: per-trade lists of different length")
    order = np.argsort(t_in, kind="mergesort")
    syms = tuple(sorted(k.split(":")[-1] for k, im in (m.get("instruments") or {}).items() if im.get("trades")))
    sample = [{"symbol": x.get("key"), "side": {1: "buy", -1: "sell"}.get(x.get("side"), "legs"), "entry_ts": x.get("entry_t"),
               "exit_ts": x.get("exit_t"), "net_bps": x.get("net_bps"), "exit_reason": x.get("exit_reason"),
               "mae_bps": x.get("mae_bps"), "mfe_bps": x.get("mfe_bps"),
               "legs": json.loads(x["legs"]) if x.get("legs") else None} for x in m.get("sample_trades") or []]
    exc = _excursions(m, len(trades))
    return RunData(start, end, ser, trades[order], chosen[order], excursions=None if exc is None else exc[order], traded_usd=float(m.get("traded_usd") or 0),
                   trade_ts=t_in[order], exit_ts=t_out[order], symbols=syms, sample=sample, run_id=run.get("id"), metrics=m)


def _event_trades(run, trades):
    """The trade file of an event run when it holds exactly the run's trades (same count and net bps), else None."""
    p = run.get("output_path")
    if not p or not Path(p).is_file() or not len(trades):
        return None
    try:
        df = pd.read_csv(p, usecols=["entry_t", "entry_px", "qty", "net_bps"])
    except (OSError, ValueError):
        return None
    if len(df) != len(trades) or not np.allclose(df["net_bps"].to_numpy(float), trades, atol=1e-4, equal_nan=True):
        return None
    return df


def _event_sample(run):
    p = run.get("output_path")
    if not p or not Path(p).exists():
        return []
    df = pd.read_csv(p, nrows=SAMPLE_TRADES)
    out = []
    for r in df.to_dict("records"):
        out.append({"symbol": r.get("symbol"), "side": "buy" if r.get("side", 0) > 0 else "sell",
                    "entry_ts": str(r.get("entry_t")), "exit_ts": str(r.get("exit_t")), "entry_price": r.get("entry_px"),
                    "exit_price": r.get("exit_px"), "net_bps": r.get("net_bps"), "exit_reason": r.get("exit_reason"),
                    "mae_bps": r.get("mae_bps"), "mfe_bps": r.get("mfe_bps")})
    return out


# -- plugin repricing ---------------------------------------------------------------------------------------------------

def reprice_fills(fills, prints_by_symbol):
    """Rule 2 for replay fills: a taker fill is valued at the worse of its price and the first print of its side at or after
    it (within 5 s). Returns the price column to use (float). `prints_by_symbol[sym]`: ts_local, px, side, recorded order."""
    px = fills["price"].astype(float).to_numpy().copy()
    for i, f in enumerate(fills.itertuples()):
        if f.role != "taker":
            continue
        tp = prints_by_symbol.get(f.instrument.split(":")[1])
        if tp is None or tp.empty:
            continue
        t = pd.Timestamp(f.ts)
        m = tp[(tp["side"] == f.side) & (tp["ts_local"] >= t) & (tp["ts_local"] < t + pd.Timedelta(seconds=TAKER_PRINT_S))]
        if len(m):
            first = float(m["px"].iloc[0])
            px[i] = max(px[i], first) if f.side == "buy" else min(px[i], first)
    return px


def plugin_trips(fills, px, fees, *, funding=(), total=None, mark=None, end=None):
    """Marked trips of one replay piece with fill prices `px` and fees `fees`: [(ts, pnl_usd, half turnover usd, marked)].
    Flat to flat over all legs, funding inside, inventory open at the piece end one more (marked) trip, so a grid cannot
    hide its stuck inventory (F4-15 R-01 / R-04). See `replay_runner.marked_trips`."""
    from lab.engine import replay_runner  # noqa: PLC0415

    return replay_runner.marked_trips(fills, px, fees, funding=funding, total=total, mark=mark, end=end)


def plugin_run_data(run, chosen_tier, venue, prints_loader=None, fee_bps=None):
    """Per-trade and per-hour values of a replay run, repriced (see module doc). `prints_loader(symbol, start, end)` reads
    `pf_trades`; None = no data connection (run left unrepriced)."""
    from lab.engine import event, replay_runner  # noqa: PLC0415

    fee_bps = fee_bps or event.fee_bps
    m = run["metrics"]
    start, end = _ts(run["window_start"]), _ts(run["window_end"])
    hours = hour_series(m.get("per_hour_net_bps") or [], start)
    dep = float(m.get("deposit_usd") or 10000)
    root = Path(run["output_path"]) if run.get("output_path") else None
    dirs = [root / r["dir"] for r in m.get("replays") or []] if root else []
    if not dirs or not all((d / "fills.csv").exists() for d in dirs) or prints_loader is None:
        # no fills, no per-trade series: one mean repeated n times would fake n observations (F4-15 R-09)
        return RunData(start, end, hours, np.zeros(0), np.zeros(0), traded_usd=float(m.get("notional_usd") or 0),
                       repriced=False, run_id=run.get("id"))
    trips_r, trips_c, adj, notional, sample, rep_total, traded_syms = [], [], {}, 0.0, [], 0.0, set()
    for d in dirs:
        summary, fills, equity = replay_runner.read_outputs(d)
        if fills.empty:
            continue
        fills = fills.sort_values("ts", kind="mergesort").reset_index(drop=True)
        syms = sorted({i.split(":")[1] for i in fills["instrument"]})
        traded_syms.update(syms)
        t0, t1 = fills["ts"].min(), fills["ts"].max() + pd.Timedelta(seconds=TAKER_PRINT_S)
        prints = {s: prints_loader(s, t0, t1) for s in syms}
        old = fills["price"].astype(float).to_numpy()
        new = reprice_fills(fills, prints)
        q = fills["qty"].astype(float).to_numpy()
        sign = np.where(fills["side"] == "buy", 1.0, -1.0)
        fee_r = fills["fee"].astype(float).to_numpy()
        if chosen_tier:
            rate = np.array([fee_bps(venue, chosen_tier, i.split(":")[1])[0 if r == "maker" else 1]
                             for i, r in zip(fills["instrument"], fills["role"], strict=True)])
            fee_c = new * q * rate / 1e4
        else:
            fee_c = fee_r
        delta = -sign * (new - old) * q  # USD, <= 0
        rep_total += float(delta.sum())
        for t, v in zip(fills["ts"], delta, strict=True):
            k = pd.Timestamp(t).floor("h")
            adj[k] = adj.get(k, 0.0) + v
        notional += float((new * q).sum())
        # the replay's marked piece P&L (fills, fees, funding, open inventory at its mark) moved to the repriced prices
        # and the chosen fees: the trips add up to it (R-01)
        pnl = (summary.get("stats") or {}).get("pnl")
        tot_r = float(pnl) + float(delta.sum()) if pnl is not None else None
        tot_c = tot_r + float((fee_r - fee_c).sum()) if tot_r is not None else None
        fund = replay_runner.funding_events(equity)
        p_end = summary.get("to") or fills["ts"].max()
        tr_r = plugin_trips(fills, new, fee_r, funding=fund, total=tot_r, end=p_end)
        tr_c = plugin_trips(fills, new, fee_c, funding=fund, total=tot_c, end=p_end)
        trips_r += tr_r
        trips_c += tr_c
        if len(sample) < SAMPLE_TRADES:
            sample += [{"symbol": ",".join(syms), "exit_ts": str(t), "net_bps": round(p / n * 1e4, 4) if n else None,
                        "entry_ts": None, "marked": mk} for t, p, n, mk in tr_r][: SAMPLE_TRADES - len(sample)]
    for k, v in adj.items():
        if k in hours.index:
            hours[k] += v / dep * 1e4
    order = np.argsort([pd.Timestamp(t).value for t, _, _, _ in trips_r], kind="mergesort")
    # per-trade unit of plugins: trip USD in bps of the deposit (fixed, as the hourly series), so the mean has the sign of
    # the USD P&L; bps of each trip's own notional weighs a grid's small winning trips like its large marked loser (R-01)
    bps = lambda tr: np.array([tr[i][1] / dep * 1e4 for i in order])  # noqa: E731
    r, c = bps(trips_r), bps(trips_c)
    for s in sample:
        s["entry_ts"] = s["entry_ts"] or s["exit_ts"]
    ts = np.array([pd.Timestamp(trips_r[i][0]).value for i in order], dtype=np.int64)
    return RunData(start, end, hours, r, c, traded_usd=notional, repriced=True, trade_ts=ts, symbols=tuple(sorted(traded_syms)),
                   reprice_bps=rep_total / (notional / 2) * 1e4 if notional else 0.0, sample=sample, run_id=run.get("id"))


def usable(runs, spec=None):
    """Newest `ok` row per (params_hash, window); windows inside one UTC day (kind `bars`: exactly one test block; kind
    `scan`: nothing, its rows are statistics of candidates, not returns). Returns (kept, ignored ids)."""
    kept, ignored = {}, []
    kind, plan = (spec or {}).get("kind"), None
    if kind == SCAN:
        return [], []
    if kind == "bars":
        from lab.engine import bars  # noqa: PLC0415

        plan = bars.plan(spec)
    for r in sorted(runs, key=lambda r: r["id"]):
        if r["status"] != "ok" or (r.get("metrics") or {}).get("aux") or r.get("window_start") is None \
                or r.get("window_end") is None:  # aux = a scratch run, never data (R-08)
            continue
        s, e = _ts(r["window_start"]), _ts(r["window_end"])
        if not bars.on_grid(plan, s, e) if plan else e > s.floor("D") + DAY:
            ignored.append(r["id"])
            continue
        kept[(r["params_hash"], s, e)] = r
    return list(kept.values()), ignored


# -- walk-forward -------------------------------------------------------------------------------------------------------

def _tstat(x):
    if len(x) < 2:
        return -math.inf
    sd = float(np.std(x, ddof=1))
    if sd == 0:
        return math.inf if np.mean(x) > 0 else (-math.inf if np.mean(x) < 0 else 0.0)
    return float(np.mean(x)) / sd * math.sqrt(len(x))


def _sharpe(x):
    x = np.asarray(x, dtype=float)
    if len(x) < 2:
        return 0.0
    sd = float(np.std(x, ddof=1))
    return float(np.mean(x)) / sd if sd > 0 else 0.0


def choose(rule, train):
    """Index of the parameter set picked on train data, or None (no set qualifies). `train` = [(index, hours array, trades
    array)] in grid order; ties go to the lower index (strict >)."""
    kind, min_n = rule
    best, best_score = None, None
    for idx, hrs, trs in train:
        if kind == "tstat":
            if len(trs) < max(min_n, 2):
                continue
            score = _tstat(trs)
        else:
            score = _sharpe(hrs)
        if best is None or score > best_score:
            best, best_score = idx, score
    return best


def _train_trades(rd, tr_end, test_start=None):
    if rd.exit_ts is not None:  # bars: missing bars can delay an exit past the purge; such a trade is not known yet
        return rd.trades[(rd.trade_ts < tr_end.value) & (rd.exit_ts <= test_start.value)]
    if rd.trade_ts is not None and len(rd.trade_ts) == len(rd.trades):
        return rd.trades[rd.trade_ts < tr_end.value]
    return rd.trades if rd.end <= tr_end else np.zeros(0)


def _times(rd):
    """Time of each trade of a run, int64 ns UTC; None when the run does not know them."""
    return rd.trade_ts if rd.trade_ts is not None and len(rd.trade_ts) == len(rd.trades) else None


def pool(rds):
    """Per-trade series of the OOS runs by entry time (R-17): moving blocks must not run instrument by instrument. A run without
    times counts at its window start; ties keep run order."""
    ts = [t if (t := _times(rd)) is not None else np.full(len(rd.trades), rd.start.value, dtype=np.int64) for rd in rds]
    if not rds or not sum(len(t) for t in ts):
        return np.zeros(0), np.zeros(0)
    order = np.argsort(np.concatenate(ts), kind="mergesort")
    return np.concatenate([rd.trades for rd in rds])[order], np.concatenate([rd.trades_chosen for rd in rds])[order]


def test_runs(runs, t0, t1):
    """The runs of one set that lie in the test part [t0, t1)."""
    return [rd for rd in runs if rd.start >= t0 and rd.end <= t1]


def _mean(x):
    return float(np.mean(x)) if len(x) else None


def _oos_is(oos_mean, is_mean):
    """Out-of-sample over in-sample mean; none without a positive in-sample mean (the ratio would read backwards)."""
    return oos_mean / is_mean if oos_mean is not None and is_mean is not None and is_mean > 0 else None


def in_out(log):
    """The in-sample / out-of-sample pair over all folds (information only). Both means weigh a fold by its OOS trades, so
    that they describe the same mix of choices; a fold without train or OOS trades is left out."""
    rows = [f for f in log if f.get("is_mean_bps") is not None and f.get("oos_trades")]
    n = sum(f["oos_trades"] for f in rows)
    means = {k: sum(f[k] * f["oos_trades"] for f in rows) / n if n else None for k in ("is_mean_bps", "oos_mean_bps")}
    return {"folds": len(rows), "oos_trades": n, **means,
            "oos_is_ratio": _oos_is(means["oos_mean_bps"], means["is_mean_bps"]), "note": IS_OOS_NOTE}


def oos_by_set(sets, grid, data, log, seed):
    """Every parameter set on every test block of the walk-forward, chosen or not (information only): a lonely good set
    with bad neighbours shows here. Computed after the choice; nothing reads it back."""
    blocks = [(_ts(f["test_from"]), _ts(f["test_to"])) for f in log]
    rows = []
    for idx, ph in sets:
        parts = [p for p in (test_runs(data.get(ph, []), t0, t1) for t0, t1 in blocks) if p]
        x = pool([rd for p in parts for rd in p])[0]
        mean, lo, hi, _ = mean_ci(x, seed + 100 + idx)
        rows.append({"set": idx, "params": grid[idx], "trades": int(len(x)), "net_bps": mean,
                     "net_bps_ci": [lo, hi] if lo is not None else None, "blocks": len(parts),
                     "folds_chosen": sum(f["chosen"] == idx for f in log)})
    return rows


def mae_mfe(rds):
    """Distribution of the OOS trades' worst and best open P&L; None unless every OOS run with trades stored them."""
    have = [rd.excursions for rd in rds if len(rd.trades)]
    if not have or any(x is None for x in have):
        return None
    from lab.engine import bars  # noqa: PLC0415

    x = np.concatenate(have)
    return {"mae_bps": bars.distribution(x[:, 0]), "mfe_bps": bars.distribution(x[:, 1]), "note": EXCURSION_NOTE}


def forward_check(rds, created, seed):
    """Forward result against the registered interval (AL-07); None without a registration time. A trade is split by its own
    time (entry; plugin: exit). A run without trade times counts only when it lies wholly on one side."""
    if created is None:
        return None
    sides, across = {False: [], True: []}, 0
    for rd in rds:
        t = _times(rd)
        if t is None:
            if rd.start < created < rd.end:
                across += len(rd.trades)
                continue
            t = np.full(len(rd.trades), rd.start.value, dtype=np.int64)
        for after in (False, True):
            keep = (t >= created.value) == after
            sides[after].append((t[keep], rd.trades[keep]))
    out = {}
    for after, parts in sides.items():
        t = np.concatenate([p[0] for p in parts] or [np.zeros(0, dtype=np.int64)])
        x = np.concatenate([p[1] for p in parts] or [np.zeros(0)])
        order = np.argsort(t, kind="mergesort")
        out[after] = t[order], x[order]

    def interval(x, seed):
        if len(x) < FORWARD_WINDOW:
            return {"trades": int(len(x)), "net_bps": None, "net_bps_ci": None}
        mean, lo, hi, _ = mean_ci(x, seed)
        return {"trades": int(len(x)), "net_bps": mean, "net_bps_ci": [lo, hi] if lo is not None else None}

    ref = interval(out[False][1], seed)
    t, x = out[True]
    windows = []
    for i in range(len(x) // FORWARD_WINDOW):
        part = slice(i * FORWARD_WINDOW, (i + 1) * FORWARD_WINDOW)
        first, last = (pd.Timestamp(int(v), tz="UTC").isoformat() for v in (t[part][0], t[part][-1]))
        windows.append({"from": first, "to": last} | interval(x[part], seed + 1 + i))
    decay, reason = None, None
    if not windows:
        reason = f"{len(x)} trades after registration, a window needs {FORWARD_WINDOW}"
    elif ref["trades"] < FORWARD_WINDOW:
        reason = f"{ref['trades']} trades before registration, the reference needs {FORWARD_WINDOW}"
    elif ref["net_bps_ci"] is None or windows[-1]["net_bps_ci"] is None:
        reason = "no interval (trades without variance)"
    else:
        decay = bool(windows[-1]["net_bps_ci"][1] < ref["net_bps_ci"][0])
    return {"note": FORWARD_NOTE, "window_trades": FORWARD_WINDOW, "reference": ref, "windows": windows,
            "windows_looked_at": len(windows), "forward_trades": int(len(x)),
            "pending_trades": int(len(x)) - len(windows) * FORWARD_WINDOW, "untimed_across_registration": int(across),
            "decay": decay, "reason": reason}


def walk_forward(sets, data, rule, purge_h, *, chooser=None, cut=Folds()):  # noqa: B008 - frozen
    """`sets`: [(index, params_hash)] in grid order; `data[params_hash]` = [RunData]. Returns the OOS pieces and fold log."""
    chooser = chooser or choose
    every = [rd for runs in data.values() for rd in runs]
    if not every:
        return [], [], None
    g0 = min(rd.start for rd in every).floor("D")
    g1 = max(rd.end for rd in every).ceil("D")
    step, size = cut.step, cut.test
    n, purge = int((g1 - g0) / step), math.ceil(purge_h * H / step)
    n_blocks = n // size
    k = min(n_blocks - 1, (n - purge - 1) // size) if n_blocks > 1 else 0
    if k < 1:
        return [], [], {"grid_from": g0.isoformat(), "grid_to": g1.isoformat(), "folds": 0}
    oos, log = [], []
    for f in purged_walk_forward(n, k, test_size=size, purge=purge, embargo=EMBARGO_H):
        tr_end = g0 + int(f.train[-1] + 1) * step if len(f.train) else g0
        t0, t1 = g0 + f.test_start * step, g0 + (f.test_end + 1) * step
        train = []
        for idx, ph in sets:
            runs = data.get(ph, [])
            hrs = np.concatenate([rd.hours[(rd.hours.index >= g0) & (rd.hours.index < tr_end)].to_numpy() for rd in runs]
                                 or [np.zeros(0)])
            if cut.tails and runs:
                ser = cut.join([rd.hours for rd in runs])
                hrs = ser[(ser.index >= g0) & (ser.index < tr_end)].to_numpy()
            # train trades: by entry time like the train hours (R-13); a run without times keeps the run-end rule
            trs = np.concatenate([_train_trades(rd, tr_end, t0) for rd in runs] or [np.zeros(0)])
            train.append((idx, hrs, trs))
        pick = chooser(rule, train)
        entry = {"fold": f.fold, "train_to": tr_end.isoformat(), "test_from": t0.isoformat(), "test_to": t1.isoformat(),
                 "chosen": pick, **dict.fromkeys(FOLD_IS_OOS)}
        if pick is not None:
            test = test_runs(data.get(dict(sets)[pick], []), t0, t1)
            entry["test_runs"] = len(test)
            if test:
                oos.append((f.fold, t0, test))
            seen = next(trs for idx, _, trs in train if idx == pick)
            out = pool(test)[0]
            is_mean, oos_mean = _mean(seen), _mean(out)
            entry |= {"is_trades": int(len(seen)), "is_mean_bps": is_mean, "oos_trades": int(len(out)),
                      "oos_mean_bps": oos_mean, "oos_is_ratio": _oos_is(oos_mean, is_mean)}
        else:
            entry["skipped"] = "no set qualifies on train"
        log.append(entry)
    return oos, log, {"grid_from": g0.isoformat(), "grid_to": g1.isoformat(), "folds": k, "purge_h": purge_h,
                      "embargo_h": EMBARGO_H}


# -- statistics ---------------------------------------------------------------------------------------------------------

def seed_of(hid, version):
    return int(hashlib.sha256(f"{hid}@v{version}".encode()).hexdigest()[:8], 16)


def mean_ci(x, seed):
    """(mean, lo, hi, one-sided p for mean > 0) of a per-trade series; None fields when it cannot be computed."""
    x = np.asarray(x, dtype=float)
    if len(x) < 2:
        return (float(x.mean()) if len(x) else None), None, None, 1.0
    if np.std(x) == 0:  # no variance, no test (F4-15 R-05): the bootstrap's null would be degenerate
        return float(x[0]), None, None, 1.0
    r = bootstrap_mean_test(x, n_boot=N_BOOT, alpha=ALPHA, seed=seed, alternative="greater")
    return r.mean, r.lo, r.hi, r.p_value


def sharpe_ci(x, seed):
    """Per-period Sharpe and a moving-block bootstrap 95 % CI (block length: Politis-White, as the mean CI)."""
    x = np.asarray(x, dtype=float)
    if len(x) < 3 or np.std(x) == 0:
        return None, None, None
    n = len(x)
    bs = int(max(1, min(n, math.ceil(politis_white_block_length(x)))))
    rng = np.random.default_rng(seed)
    nb = math.ceil(n / bs)
    starts = rng.integers(0, n - bs + 1, size=(N_BOOT, nb))
    idx = (starts[:, :, None] + np.arange(bs)[None, None, :]).reshape(N_BOOT, -1)[:, :n]
    s = x[idx]
    sd = s.std(axis=1, ddof=1)
    sr = np.where(sd > 0, s.mean(axis=1) / np.where(sd > 0, sd, 1), 0.0)
    return _sharpe(x), float(np.percentile(sr, 2.5)), float(np.percentile(sr, 97.5))


def dsr(hours, n_trials, trial_sharpes):
    x = np.asarray(hours, dtype=float)
    if len(x) < 3 or np.std(x) == 0:
        return None, None
    sr, n, skew, kurt = sharpe_moments(x)
    ts = [s for s in trial_sharpes if s is not None and math.isfinite(s)]
    var = float(np.var(ts, ddof=1)) if len(ts) >= 2 else 1.0 / (n - 1)
    try:
        return deflated_sharpe_ratio(sr, n, skew, kurt, max(int(n_trials), 1), var), var
    except ValueError:
        return None, var


def pbo(sets, data, min_rows=2):
    """CSCV over the grid: hourly net of every set on the hours all sets cover. None when < 2 sets or too few hours.
    `min_rows`: shortest block; for bars at least the purge, so that a trade does not sit in several blocks."""
    cols = []
    for _, ph in sets:
        runs = data.get(ph, [])
        if not runs:
            return None
        s = pd.concat([rd.hours for rd in runs])
        cols.append(s.groupby(level=0).sum())
    if len(cols) < 2:
        return None
    m = pd.concat(cols, axis=1, join="inner").sort_index().to_numpy()
    nb = min(16, (m.shape[0] // max(2, min_rows)) // 2 * 2)
    if nb < 4:
        return None
    return float(pbo_cscv(m, n_blocks=nb).pbo)


def lag1(x):
    x = np.asarray(x, dtype=float)
    if len(x) < 3 or np.std(x) == 0:
        return 0.0
    r = float(np.corrcoef(x[:-1], x[1:])[0, 1])
    return 0.0 if not math.isfinite(r) else max(-0.9, min(0.9, r))


def verdict(v):
    """Fixed rule (plan F4). `v`: ci_lo, ci_hi, dsr, pbo, q, oos_trades, kind, parity, repriced (bars: gate,
    grid_sets). Returns (verdict, reasons)."""
    if v.get("kind") == SCAN:  # whatever the numbers are: the best of many pairs is a candidate, not a result
        return "no evidence", ["a scan only nominates candidates"]
    if v.get("ci_hi") is not None and v["ci_hi"] < 0:
        return "negative", ["retail CI entirely below 0"]
    why = []
    if v.get("ci_lo") is None or v["ci_lo"] <= 0:
        why.append("retail CI not above 0")
    if v.get("dsr") is None or v["dsr"] < DSR_MIN:
        why.append(f"DSR < {DSR_MIN}")
    if v.get("pbo") is not None and v["pbo"] > PBO_MAX:
        why.append(f"PBO > {PBO_MAX}")
    if v.get("q") is None or v["q"] > Q_MAX:
        why.append(f"BH q > {Q_MAX}")
    if (v.get("oos_trades") or 0) < MIN_TRADES:
        why.append(f"fewer than {MIN_TRADES} OOS trades")
    if v.get("code_issue"):
        why.append(f"run code not reproducible: {v['code_issue']}")
    if v.get("kind") == "event" and v.get("parity") != "passed":
        why.append(f"engine parity {v.get('parity')}")
    if v.get("kind") == "plugin" and v.get("repriced") is not True:
        why.append("taker repricing not applied")
    if v.get("kind") == "bars":
        if v.get("gate") != "passed":
            why.append(f"bars gate {v.get('gate') or 'missing'}")
        if (v.get("grid_sets") or 0) > 1 and v.get("pbo") is None:
            why.append("PBO not computable for the grid")
    return ("evidence" if not why else "no evidence"), why


def _hyp_key(s):
    m = re.fullmatch(r"\s*([A-Za-z0-9_.-]+?)\s*(?:@|\s)\s*[vV]?(\d+)\s*", str(s or ""))
    return f"{m.group(1)}@v{int(m.group(2))}" if m else None


def parity_record(hid, version, path=None):
    """(status, sha256 of the record) of the engine-parity record of `hid@v<version>`; ("pending", None) without one.

    The file (`PARITY_FILE`, per checkout) is one record naming its hypothesis (`"hypothesis": "H04 v1"`, as
    `parity/compare.py` writes it) or `{"hypotheses": {"H04@v1": record, ...}}`. A record counts only for the hypothesis
    version it names: parity of one setup does not unlock another (F4-15 R-02)."""
    try:
        data = json.loads(Path(path or PARITY_FILE).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return "pending", None
    if not isinstance(data, dict):
        return "pending", None
    recs = data["hypotheses"] if isinstance(data.get("hypotheses"), dict) else {data.get("hypothesis"): data}
    want = f"{hid}@v{int(version)}"
    for k, rec in recs.items():
        if isinstance(rec, dict) and _hyp_key(k) == want:
            digest = hashlib.sha256(json.dumps(rec, sort_keys=True, default=str).encode()).hexdigest()
            return rec.get("status", "pending"), digest
    return "pending", None


def parity_status(kind, hid=None, version=None, path=None):
    """Engine parity of an event hypothesis version (None for other kinds)."""
    if kind != "event":
        return None
    return parity_record(hid, version, path)[0] if hid is not None and version is not None else "pending"


def bars_gate(runs):
    """"passed", or why the gate of a bars hypothesis is not: every run used must carry the record the engine made of the code
    it ran (causality perturbation test, known-answer trades), all of them of one code."""
    recs = [(r["metrics"], (r["metrics"] or {}).get("gate")) for r in runs]
    if not recs or not all(isinstance(g, dict) and g.get("code") for _, g in recs):
        return "missing"
    if len({g["code"] for _, g in recs}) > 1:
        return "recorded for different code"
    for m, g in recs:
        if g.get("known_answer") != "passed":
            return f"known answer {g.get('known_answer') or 'missing'}"
        if g.get("causality") != "passed" and (g.get("causality") != "untested" or m.get("trades")):
            return f"causality {g.get('causality') or 'missing'}"
    if not any(g.get("causality") == "passed" for _, g in recs):
        return "causality untested"
    return "passed"


def _bucket(keys, x):
    return {str(k): {"trades": int((keys == k).sum()), "net_bps": float(x[keys == k].mean())} for k in np.unique(keys)}


def bars_extra(rds, trades, hours):
    """Numbers shown beside the verdict of a bars hypothesis; none of them is an input of it. OOS only; times are entries, UTC."""
    ts = np.concatenate([rd.trade_ts for rd in rds] or [np.zeros(0, dtype=np.int64)])
    x = np.concatenate([rd.trades for rd in rds] or [np.zeros(0)])
    t = pd.to_datetime(ts, unit="ns", utc=True)
    eq = np.concatenate(([0.0], hours.cumsum().to_numpy())) if len(hours) else np.zeros(1)
    lost = -float(trades[trades < 0].sum())
    ms = [rd.metrics or {} for rd in rds]
    base = [(m["baseline_random"]["mean_net_bps"], m["trades"]) for m in ms if m.get("baseline_random")]
    rand = sum(b * n for b, n in base) / sum(n for _, n in base) if base else None
    return {
        "max_drawdown_bps": float((np.maximum.accumulate(eq) - eq).max()),  # of the deposit, marked at every close
        "profit_factor": float(trades[trades > 0].sum()) / lost if lost > 0 else None,
        "win_rate": float((trades > 0).mean()) if len(trades) else None,
        "by_hour": _bucket(t.hour.to_numpy(), x) if len(x) else {},
        "by_weekday": _bucket(t.day_of_week.to_numpy(), x) if len(x) else {},  # 0 = Monday
        "random_entry_net_bps": rand,
        "edge_over_random_bps": float(x.mean()) - rand if rand is not None else None,
        **{k: sum(int(m.get(k) or 0) for m in ms) for k in (
            "trades_exit_after_window", "marked_trades", "delayed_exits", "skipped_missing_signal_bar",
            "skipped_missing_entry_bar", "trades_funding_gap")},
    }


def by_regime(rds, hours, step, regime, seed, kind):
    """OOS trades and hours per volatility label and per trend label (two tables, each adds up to all trades); None without
    labels or OOS runs. `regime(times)`: frame of the labels at those times. A run without trade times is `unknown`."""
    if regime is None or not rds:
        return None
    # one order for all trades, by time, as in `pool`: the bootstrap blocks run along time
    ts = np.concatenate([t if (t := _times(rd)) is not None else np.full(len(rd.trades), rd.start.value) for rd in rds])
    timed = np.concatenate([np.full(len(rd.trades), _times(rd) is not None) for rd in rds])
    order = np.argsort(ts, kind="mergesort")
    x, ts, timed = np.concatenate([rd.trades for rd in rds])[order], ts[order].astype(np.int64), timed[order]
    grid = [t + i * H for t in hours.index for i in range(int(step / H))]  # a daily series: every hour of the day
    labels = regime(pd.DatetimeIndex(pd.to_datetime(ts, unit="ns", utc=True)).append(
        pd.DatetimeIndex(pd.to_datetime(grid, utc=True)).as_unit("ns")))
    out = {"market": REGIME_MARKET | regime_label.PARAMS, "label_time": "exit" if kind == "plugin" else "entry"}
    for name, values in regime_label.LABELS.items():
        got = labels[name].to_numpy()
        of_trade, of_hour = np.where(timed, got[: len(x)], regime_label.UNKNOWN), got[len(x):]
        rows = []
        for label in values:
            part, seed = x[of_trade == label], seed + 1
            lo, hi = mean_ci(part, seed)[1:3] if len(part) >= MIN_TRADES else (None, None)
            rows.append({"label": label, "trades": int(len(part)), "net_bps": _mean(part), "sum_bps": float(part.sum()),
                         "net_bps_ci": [lo, hi] if lo is not None else None,
                         "oos_hours_share": float((of_hour == label).mean()) if len(of_hour) else None})
        out[name] = rows
    if kind == "plugin":
        out["label_time_note"] = "plugin trips only know their exit time: the label is the one at the exit, not at the entry"
    return out | {"note": REGIME_NOTE}


def scan_result(spec, runs):
    """`lab_results.metrics` of a scan: size of the tested family and its window, never a claim."""
    rows = [r for r in runs if not (r.get("metrics") or {}).get("aux")]
    ok = {r["params_hash"]: r for r in rows if r["status"] == "ok"}
    q = [(r["metrics"] or {}).get("q") for r in ok.values()]
    ws = [(_ts(r["window_start"]), _ts(r["window_end"])) for r in rows if r.get("window_start") and r.get("window_end")]
    inputs = {"kind": SCAN}
    v, why = verdict(inputs)
    return _clean({"verdict": v, "verdict_reasons": why, "verdict_inputs": inputs, "kind": SCAN, "p_value": None,
                   "family_size": len(param_sets(spec)), "candidates_ok": len(ok),
                   "candidates_failed": len({r["params_hash"] for r in rows} - set(ok)),
                   "nominated": sum(x is not None and x <= Q_MAX for x in q), "nominated_q_max": Q_MAX,
                   "data_from": min(s for s, _ in ws) if ws else None, "data_to": max(e for _, e in ws) if ws else None,
                   "runs_total": len(runs), "trials_family": len({r["params_hash"] for r in runs})})


def evaluate(spec, runs, *, created_at=None, family_trials=None, trial_sharpes=None, board_p=None, run_data=None,
             printed_usd=None, parity=None, chooser=None, regime=None):
    """Pure evaluation of one hypothesis version (no database). `runs`: lab_runs rows as dicts (id, params_hash, params, fold,
    window_start, window_end, status, metrics, output_path). `run_data(run) -> RunData` (default: from metrics only, no
    repricing). `board_p`: {key: p} of the other evaluated hypotheses (BH across the board). `printed_usd(windows)`: printed
    notional of the instruments in those windows (capacity). `regime(times)`: market labels at those times
    (`by_regime`). Returns the `lab_results.metrics` dict, `verdict` inside."""
    kind = spec.get("kind", "event")
    if kind == SCAN:
        return scan_result(spec, runs)
    cut = folds_of(spec)
    verdict_tier, chosen_tier = tiers(spec)
    rule = objective(spec)
    purge_h = purge_hours(spec)
    seed = seed_of(spec["id"], spec["version"])
    grid = param_sets(spec)
    sets = [(i, registry.params_hash(p)) for i, p in enumerate(grid)]
    known = {ph for _, ph in sets}
    keep, ignored = usable(runs, spec)
    if run_data is None:
        def run_data(r):
            if kind == "bars":
                return bars_run_data(r, chosen_tier)
            return event_run_data(r, chosen_tier, verdict_tier) if kind == "event" else plugin_run_data(r, chosen_tier, None)
    data = {}
    outside = 0
    for r in sorted(keep, key=lambda r: (_ts(r["window_start"]), r["id"])):
        if r["params_hash"] not in known:
            outside += 1
            continue
        data.setdefault(r["params_hash"], []).append(run_data(r))
    oos, log, grid_info = walk_forward(sets, data, rule, purge_h, chooser=chooser, cut=cut)

    hours = pd.concat([rd.hours[(rd.hours.index >= t0) & ((rd.hours.index < t0 + cut.block) | cut.tails)]
                       for _, t0, rds in oos for rd in rds]
                      ) if oos else pd.Series(dtype=float)
    hours = hours.groupby(level=0).sum().sort_index() if len(hours) else hours
    oos_runs = [rd for _, _, rds in oos for rd in rds]
    trades, trades_c = pool(oos_runs)

    mean_r, lo_r, hi_r, p = mean_ci(trades, seed)
    mean_c, lo_c, hi_c, _ = mean_ci(trades_c, seed + 1)
    sr, sr_lo, sr_hi = sharpe_ci(hours.to_numpy(), seed + 2)
    n_trials = family_trials if family_trials is not None else len({r["params_hash"] for r in runs})
    if trial_sharpes is None:
        trial_sharpes = [_sharpe(cut.join([rd.hours for rd in data[ph]]).to_numpy()) for _, ph in sets if data.get(ph)]
    d, var_tr = dsr(hours.to_numpy(), n_trials, trial_sharpes)
    pbo_v = pbo(sets, data, math.ceil(purge_h * H / cut.step) if kind == "bars" else 2) if len(sets) > 1 else None
    mde = None
    if len(trades) >= 2:
        mde = mde_mean(float(np.std(trades, ddof=1)), len(trades), alpha=ALPHA, power=POWER, two_sided=True,
                       rho=lag1(trades))
    created = _ts(created_at) if created_at is not None else None
    fwd = [rd for rd in oos_runs if created is not None and rd.start >= created]
    fwd_trades = np.concatenate([rd.trades for rd in fwd] or [np.zeros(0)])
    fwd_hours = hours[hours.index >= created] if created is not None and len(hours) else pd.Series(dtype=float)
    cap = None
    if printed_usd is not None and oos_runs:
        printed = printed_usd([(rd.start, rd.end, rd.symbols) for rd in oos_runs])
        if printed:
            cap = sum(rd.traded_usd for rd in oos_runs) / printed
    repriced = None
    if kind == "plugin":
        flags = [rd.repriced for rd in oos_runs]
        repriced = bool(flags) and all(flags)
    key = f"{spec['id']}@v{spec['version']}"
    ps = dict(board_p or {})
    ps[key] = p
    q = board_q(ps)[key]
    par, par_digest = parity, None
    if par is None and kind == "event":
        par, par_digest = parity_record(spec["id"], spec["version"])
    code_issue = code_issue_of(runs)
    inputs = {"code_issue": code_issue, "ci_lo": lo_r, "ci_hi": hi_r, "dsr": d, "pbo": pbo_v, "q": q, "oos_trades": int(len(trades)), "kind": kind,
              "parity": par, "parity_digest": par_digest, "repriced": repriced}
    if kind == "bars":
        inputs |= {"gate": bars_gate([r for r in keep if r["params_hash"] in known]), "grid_sets": len(sets)}
    v, why = verdict(inputs)
    eq = hours.cumsum() if len(hours) else hours
    fold_of = {t: fo for fo, t0, _ in oos for t in pd.date_range(t0, t0 + cut.block, freq=cut.step, inclusive="left")}
    sample = [dict(s, fold=fo) for fo, _, rds in oos for rd in rds for s in rd.sample][:SAMPLE_TRADES]
    all_windows = [(rd.start, rd.end) for runs_ in data.values() for rd in runs_]
    m = {
        "verdict": v, "verdict_reasons": why, "verdict_inputs": inputs,
        "kind": kind, "trade_unit": "bps of deposit" if kind == "plugin" else "bps of trade notional",
        "objective_rule": list(rule), "folds": log, "walk_forward": grid_info, "is_oos": in_out(log),
        "oos_by_set": oos_by_set(sets, grid, data, log, seed), "oos_by_set_note": BY_SET_NOTE,
        "mae_mfe": mae_mfe(oos_runs), "by_regime": by_regime(oos_runs, hours, cut.step, regime, seed + 10, kind),
        "data_from": min(s for s, _ in all_windows).isoformat() if all_windows else None,
        "data_to": max(e for _, e in all_windows).isoformat() if all_windows else None,
        "oos_trades": int(len(trades)), "oos_hours": int(len(hours)), "oos_days": len(oos),
        "fee_tier_verdict": verdict_tier, "fee_tier_chosen": chosen_tier,
        "net_bps_retail": mean_r, "net_bps_retail_ci": [lo_r, hi_r] if lo_r is not None else None, "p_value": p,
        "net_bps_chosen": mean_c if chosen_tier else None,
        "net_bps_chosen_ci": [lo_c, hi_c] if chosen_tier and lo_c is not None else None,
        "sharpe": sr, "sharpe_ci": [sr_lo, sr_hi] if sr_lo is not None else None, "sharpe_period": "hour",
        "dsr": d, "trials_family": int(n_trials), "trial_sharpe_var": var_tr, "pbo": pbo_v, "grid_sets": len(sets),
        "bh_q": q, "bh_m": len(ps), "mde_bps": mde,
        "forward_since": created.isoformat() if created is not None else None,
        "forward_trades": int(len(fwd_trades)),
        "forward_net_bps": float(fwd_trades.mean()) if len(fwd_trades) else None,
        "forward_hours": int(len(fwd_hours)),
        "forward_hourly_bps": float(fwd_hours.mean()) if len(fwd_hours) else None,
        "forward_check": forward_check(oos_runs, created, seed + 1000),
        "capacity_share": cap, "capacity_exact": all(rd.traded_exact for rd in oos_runs) if oos_runs else None,
        "engine_parity": par, "taker_repriced": repriced, "code_ok": code_issue is None, "code_issue": code_issue,
        "taker_reprice_bps": (float(np.mean([rd.reprice_bps for rd in oos_runs])) if kind == "plugin" and oos_runs else None),
        "runs_aux": sum(1 for r in runs if (r.get("metrics") or {}).get("aux")),
        "runs_total": len(runs), "runs_used": sum(len(x) for x in data.values()), "ignored_runs": ignored,
        "runs_outside_grid": outside,
        "oos_equity": [{"ts": t.isoformat(), "net_bps": round(float(x), 6), "fold": fold_of.get(t)} for t, x in eq.items()],
        "sample_trades": sample,
    }
    if kind == "bars":
        per_h, day = int(cut.step / H), cut.step == DAY
        ann = math.sqrt(365 if day else 8760)
        m |= {"trade_unit": "bps of gross trade notional", "sharpe_period": "day" if day else "hour",
              "sharpe_annual": sr * ann if sr is not None else None,
              "sharpe_annual_ci": [sr_lo * ann, sr_hi * ann] if sr_lo is not None else None,
              "oos_periods": int(len(hours)), "oos_hours": int(len(hours)) * per_h, "oos_days": len(oos) * (cut.block // DAY),
              "forward_hours": int(len(fwd_hours)) * per_h,
              "forward_hourly_bps": float(fwd_hours.mean()) / per_h if len(fwd_hours) else None,
              "gate": inputs["gate"], "bars": bars_extra(oos_runs, trades, hours)}
    return _clean(m)


def code_issue_of(runs):
    """Why the ok runs of a version are not one reproducible body of code (R-07), or None: any run from a dirty tree, or runs
    stored with different setup code blobs (a re-run after a code change replaces the earlier result in `usable`). Runs
    recorded before the blob existed carry none and are not compared."""
    ok = [r for r in runs if r.get("status") == "ok"]
    dirty = sum(str(r.get("build_commit") or "").endswith("-dirty") for r in ok)
    blobs = {(r.get("metrics") or {}).get("code_blob") for r in ok} - {None}
    why = []
    if dirty:
        why.append(f"{dirty} run(s) from a dirty tree")
    if len(blobs) > 1:
        why.append(f"mixed setup code ({len(blobs)} versions)")
    return "; ".join(why) or None


def merge_windows(windows, default=()):
    """{symbol: [(start, end)]} with overlapping windows of one symbol merged (R-15); windows = [(start, end, symbols)]."""
    per = {}
    for w in windows:
        s, e = w[0], w[1]
        for sym in (w[2] if len(w) > 2 and w[2] else default):
            per.setdefault(sym, []).append((s, e))
    out = {}
    for sym, ws in per.items():
        merged = []
        for s, e in sorted(ws):
            if merged and s <= merged[-1][1]:
                merged[-1] = (merged[-1][0], max(merged[-1][1], e))
            else:
                merged.append((s, e))
        out[sym] = merged
    return out


def board_q(pvals):
    keys = sorted(pvals)
    p = np.array([1.0 if pvals[k] is None else float(pvals[k]) for k in keys])
    _, q = bh_fdr(p, alpha=Q_MAX)
    return {k: float(x) for k, x in zip(keys, q, strict=True)}


def _clean(v):
    if isinstance(v, dict):
        return {str(k): _clean(x) for k, x in v.items()}
    if isinstance(v, (list, tuple)):
        return [_clean(x) for x in v]
    if isinstance(v, (np.integer,)):
        return int(v)
    if isinstance(v, (np.bool_,)):
        return bool(v)
    if isinstance(v, (float, np.floating)):
        return float(v) if math.isfinite(float(v)) else None
    if isinstance(v, pd.Timestamp):
        return v.isoformat()
    return v


# -- database -----------------------------------------------------------------------------------------------------------

RUN_COLS = ("id", "params_hash", "params", "fold", "window_start", "window_end", "status", "engine", "metrics",
            "output_path", "created_at", "build_commit")


def load_hypothesis(conn, hid, version=None):
    with conn.cursor() as cur:
        if version is None:
            cur.execute("SELECT spec, created_at, family FROM lab_hypotheses WHERE id = %s ORDER BY version DESC LIMIT 1",
                        (hid,))
        else:
            cur.execute("SELECT spec, created_at, family FROM lab_hypotheses WHERE id = %s AND version = %s", (hid, version))
        row = cur.fetchone()
    if row is None:
        raise registry.RegistryError(f"{hid}{'' if version is None else f'@v{version}'} is not registered")
    return row[0], row[1], row[2]


def load_runs(conn, hid, version, cols=RUN_COLS):
    with conn.cursor() as cur:
        cur.execute(f"SELECT {', '.join(cols)} FROM lab_runs WHERE hypothesis_id = %s AND hypothesis_version = %s"
                    " ORDER BY id", (hid, version))
        return [dict(zip(cols, r, strict=True)) for r in cur.fetchall()]


def family_sharpes(conn, family, skip=None, step=H):
    """Full-sample Sharpe per `step` of every trial of the family (other hypothesis versions from their stored metrics). A
    trial with another series period (bars, 1h against 1d) is scaled by the square root of time; scans have no returns."""
    with conn.cursor() as cur:
        cur.execute(
            "SELECT r.hypothesis_id, r.hypothesis_version, r.params_hash, r.id, r.window_start, r.window_end, r.status,"
            " r.metrics, h.spec FROM lab_runs r"
            " JOIN lab_hypotheses h ON h.id = r.hypothesis_id AND h.version = r.hypothesis_version"
            " WHERE h.family = %s ORDER BY r.id", (family,))
        rows = cur.fetchall()
    per, cuts = {}, {}
    for hid, ver, ph, rid, ws, we, st, m, spec in rows:
        if (hid, ver) == skip:
            continue
        run = {"id": rid, "params_hash": ph, "window_start": ws, "window_end": we, "status": st}
        keep, _ = usable([run], spec)
        if keep:
            cuts[(hid, ver, ph)] = folds_of(spec)
            per.setdefault((hid, ver, ph), {})[(ws, we)] = (
                bars_run_data({**run, "metrics": m}, None).hours if spec.get("kind") == "bars"
                else hour_series(m.get("per_hour_net_bps") or [], ws))
    return {k: _sharpe(cuts[k].join(list(v.values())).to_numpy()) * math.sqrt(step / cuts[k].step) for k, v in per.items()}


def board_rows(conn):
    with conn.cursor() as cur:
        cur.execute("SELECT hypothesis_id, hypothesis_version, verdict, metrics FROM lab_results")
        return [{"key": f"{a}@v{b}", "id": a, "version": b, "verdict": c, "metrics": d or {}} for a, b, c, d in cur.fetchall()]


def write(conn, spec, metrics):
    """Store this result, then re-compute BH q and the verdict of every other row of the board (same fixed rule)."""
    hid, ver = spec["id"], spec["version"]
    trials = registry.save_result(conn, hid, ver, verdict=metrics["verdict"], metrics=metrics)
    rows = board_rows(conn)
    q = board_q({r["key"]: r["metrics"].get("p_value") for r in rows})
    with conn, conn.cursor() as cur:
        for r in rows:
            inp = dict(r["metrics"].get("verdict_inputs") or {})
            inp["q"] = q[r["key"]]
            v, why = verdict(inp)
            patch = {"bh_q": q[r["key"]], "bh_m": len(rows), "verdict": v, "verdict_reasons": why, "verdict_inputs": inp}
            cur.execute("UPDATE lab_results SET verdict = %s, metrics = metrics || %s::jsonb"
                        " WHERE hypothesis_id = %s AND hypothesis_version = %s",
                        (v, registry.canonical_json(patch), r["id"], r["version"]))
    return trials, q


def data_loaders(spec, data_conn):
    """(prints_loader, printed_usd) over `pf_trades` for pf venues; (None, None) without a data connection or for LAT-02."""
    ds = spec.get("data_spec") or {}
    venue = ds.get("venue")
    if data_conn is None or not venue or venue == "binance_spot" or spec.get("kind") in ("bars", SCAN):
        return None, None
    from lab.data import db as datadb  # noqa: PLC0415
    from lab.data import pf  # noqa: PLC0415

    def prints_loader(symbol, start, end):
        return pf.prints(data_conn, venue, symbol, start, end, clock="ts_local")

    def printed_usd(windows):
        total = 0.0
        for sym, ws in merge_windows(windows, tuple(ds.get("instruments") or [])).items():
            for s, e in ws:
                r = datadb.rows(data_conn, "SELECT coalesce(sum(px * qty), 0) FROM pf_trades WHERE venue = %s"
                                           " AND symbol = %s AND ts >= %s AND ts < %s",
                                (venue, sym, s.to_pydatetime(), e.to_pydatetime()))
                total += float(r[0][0])
        return total

    return prints_loader, printed_usd


def regime_loader(data_conn):
    """`regime(times)` over the bar store: the labels of REGIME_MARKET at those times; None without a data connection."""
    if data_conn is None:
        return None
    from lab.data import bars as store  # noqa: PLC0415

    def regime(times):
        first = times.min().floor("h") - regime_label.LOOKBACK_BARS * H
        frame, _ = store.load(REGIME_MARKET["venue"], REGIME_MARKET["symbol"], REGIME_MARKET["interval"], first, times.max(),
                              conn=data_conn)
        return regime_label.labels_at(regime_label.label_bars(frame), times)

    return regime


def run_eval(conn, hid, version=None, *, data_conn=None, parity=None, chooser=None):
    """Evaluate from the registry. Returns (spec, metrics); writes nothing."""
    spec, created_at, family = load_hypothesis(conn, hid, version)
    ver, kind = spec["version"], spec.get("kind", "event")
    runs = load_runs(conn, hid, ver)
    if kind == SCAN:
        m = evaluate(spec, runs)
        return spec, m | {"trials_family": registry.trial_count(conn, family=family), "trials_global": registry.trial_count(conn)}
    vtier, chosen = tiers(spec)
    prints_loader, printed_usd = data_loaders(spec, data_conn)
    venue = (spec.get("data_spec") or {}).get("venue")

    def run_data(r):
        if kind == "bars":
            return bars_run_data(r, chosen)
        return event_run_data(r, chosen, vtier) if kind == "event" else plugin_run_data(r, chosen, venue, prints_loader)

    cache = {}

    def cached(r):  # each run is read (and repriced) once
        if r["id"] not in cache:
            cache[r["id"]] = run_data(r)
        return cache[r["id"]]

    # trial Sharpe variance of DSR: this version's own trials (repriced) + the family's other versions
    keep, _ = usable(runs, spec)
    own, cut = {}, folds_of(spec)
    for r in keep:
        own.setdefault(r["params_hash"], []).append(cached(r).hours)
    sharpes = [_sharpe(cut.join(v).to_numpy()) for v in own.values()]
    sharpes += list(family_sharpes(conn, family, skip=(hid, ver), step=cut.step).values())
    key = f"{hid}@v{ver}"
    m = evaluate(spec, runs, created_at=created_at, run_data=cached, printed_usd=printed_usd, parity=parity,
                 family_trials=registry.trial_count(conn, family=family), trial_sharpes=sharpes, chooser=chooser,
                 regime=regime_loader(data_conn),
                 board_p={r["key"]: r["metrics"].get("p_value") for r in board_rows(conn) if r["key"] != key})
    m["trials_global"] = registry.trial_count(conn)
    return spec, m


def info_lines(m):
    """The printed lines of the numbers that inform only (none for a scan)."""
    s = m.get("is_oos")
    if not s:
        return []

    def n(v):
        return "-" if v is None else f"{v:.2f}"

    out = [f"in sample {n(s['is_mean_bps'])} -> out of sample {n(s['oos_mean_bps'])} bps per trade, ratio"
           f" {n(s['oos_is_ratio'])}, {s['folds']} folds (information only)",
           f"all sets out of sample ({m['oos_by_set_note']}):"]
    for r in m["oos_by_set"]:
        ci = r["net_bps_ci"] or [None, None]
        out.append(f"  {json.dumps(r['params'], sort_keys=True)}: {n(r['net_bps'])} [{n(ci[0])}, {n(ci[1])}] bps,"
                   f" {r['trades']} trades, chosen in {r['folds_chosen']} folds")
    g = m.get("by_regime")
    if g:
        out.append(f"by {g['market']['symbol']} {g['market']['interval']} regime at the {g['label_time']} ({g['note']}):")
        for name in regime_label.LABELS:
            for r in g[name]:
                ci = r["net_bps_ci"] or [None, None]
                share = "-" if r["oos_hours_share"] is None else f"{r['oos_hours_share']:.0%}"
                out.append(f"  {name} {r['label']}: {n(r['net_bps'])} [{n(ci[0])}, {n(ci[1])}] bps, sum {n(r['sum_bps'])},"
                           f" {r['trades']} trades, {share} of the hours")
    f = m.get("forward_check")
    if f:
        def span(r):
            ci = r["net_bps_ci"] or [None, None]
            return f"{n(r['net_bps'])} [{n(ci[0])}, {n(ci[1])}] bps, {r['trades']} trades"

        flag = {True: "DECAY", False: "no decay flag", None: f"no flag: {f['reason']}"}[f["decay"]]
        out.append(f"forward check: {flag}; {f['windows_looked_at']} windows of {f['window_trades']} trades looked at,"
                   f" {f['pending_trades']} trades waiting ({f['note']}):")
        out.append(f"  before registration: {span(f['reference'])}")
        out += [f"  window {i} {w['from'][:10]} .. {w['to'][:10]}: {span(w)}" for i, w in enumerate(f["windows"], 1)]
        if f["untimed_across_registration"]:
            out.append(f"  left out: {f['untimed_across_registration']} trades without a time in runs across the registration")
    return out


def main(argv):
    ap = argparse.ArgumentParser(prog="python -m lab eval")
    ap.add_argument("hypothesis", help="hypothesis id")
    ap.add_argument("--version", type=int, help="default: the latest registered version")
    ap.add_argument("--dry-run", action="store_true", help="print the result, write nothing")
    ap.add_argument("--no-data", action="store_true", help="no pf_trades reads: plugin runs stay unrepriced, no capacity")
    ap.add_argument("--json", action="store_true", help="print the whole metrics JSON")
    a = ap.parse_args(argv)
    conn = registry.connect()
    data_conn = None
    if not a.no_data:
        from lab.data.db import connect as data_connect  # noqa: PLC0415

        data_conn = data_connect()
    spec, m = run_eval(conn, a.hypothesis, a.version, data_conn=data_conn)
    if not a.dry_run:
        trials, _ = write(conn, spec, m)
        m["trials"] = trials
    if a.json:
        print(json.dumps(m, indent=1, default=str))
    else:
        short = {k: m.get(k) for k in ("verdict", "oos_trades", "net_bps_retail", "net_bps_retail_ci", "net_bps_chosen",
                                       "sharpe", "dsr", "pbo", "bh_q", "mde_bps", "forward_trades", "capacity_share",
                                       "taker_repriced", "engine_parity", "trials_family", "trials_global")}
        if m.get("kind") in ("bars", SCAN):
            short |= {k: m[k] for k in ("gate", "sharpe_period", "sharpe_annual", "bars", "family_size", "nominated") if k in m}
        print(f"{spec['id']}@v{spec['version']} " + json.dumps(short, default=str))
        print("reasons: " + "; ".join(m["verdict_reasons"]) if m["verdict_reasons"] else "reasons: -")
        for line in info_lines(m):
            print(line)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
