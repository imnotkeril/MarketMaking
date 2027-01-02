"""The one study run of PREREG.md: `python -m lab.movers.study` from research/.

`--fetch` only fills the caches (quotes, klines) and prints no return.
"""
import csv
import sys
from datetime import datetime, timedelta, timezone
from itertools import product
from pathlib import Path

import numpy as np

from lab.data.db import connect

from . import data as D
from . import rules as R
from . import stats as S

HERE = Path(__file__).resolve().parent
RESULTS = HERE / "results"
WINDOWS = (30, 60, 300)  # seconds
THRESHOLDS = (0.005, 0.01, 0.02, 0.03)
HORIZONS = (60, 300, 900)  # seconds
COOLDOWN_S = 900
FLOOR = 500_000.0  # USDT of 24 h quote volume
FEE_BPS = 12.0
KLINE_SPREAD_BPS = 2.0  # klines hold trade prices, not quotes
TEST_FROM = datetime(2026, 12, 16, tzinfo=timezone.utc)
TRIALS = list(product(WINDOWS, THRESHOLDS, HORIZONS))
KLINE_TRIALS = [t for t in TRIALS if t[0] >= 60]


class Bag:
    """Events of one trial, over all symbols."""

    def __init__(self):
        self.net, self.mid, self.day, self.side = [], [], [], []
        self.dropped_gap = self.dropped_window = self.below_volume = 0

    def add(self, ev, out, mid_out, cost, day_of):
        self.dropped_gap += out.dropped_gap
        self.dropped_window += ev.dropped_window
        self.below_volume += ev.below_volume
        self.net.append(out.gross[out.keep] - cost)
        self.mid.append(mid_out.gross[out.keep])
        self.day.append(day_of[ev.index[out.keep]])
        self.side.append(ev.side[out.keep])

    def arrays(self):
        return tuple(np.concatenate(x) if x else np.array([]) for x in (self.net, self.mid, self.day, self.side))


def evaluate(bags, trials, price, buy, sell, volume, day_of, *, step_s, cost):
    """Add one symbol's events to the bags. `price` drives the signal; `buy` / `sell` are the tradable prices."""
    mid = (buy + sell) / 2.0
    for window, threshold in dict.fromkeys((w, x) for w, x, _ in trials):
        ev = R.detect(price, window // step_s, threshold, COOLDOWN_S // step_s, volume=volume, floor=FLOOR)
        for h in HORIZONS:
            out = R.outcomes(ev, buy, sell, h // step_s)
            bags[(window, threshold, h)].add(ev, out, R.outcomes(ev, mid, mid, h // step_s), cost, day_of)


def bbo_sample(conn, log=print):
    days = list(D.days(D.BBO_FROM, D.BBO_TO))
    symbols = {}
    for day in days:
        for s in D.bbo_symbols(conn, day):
            symbols.setdefault(s, []).append(day)
    log(f"recorded symbols: {len(symbols)}")
    bags = {t: Bag() for t in TRIALS}
    day_of = np.repeat(np.array([d.toordinal() for d in days]), 86400)
    seconds = {d.toordinal(): np.zeros(86400, dtype=bool) for d in days}
    symbol_seconds = 0
    for k, (symbol, present) in enumerate(sorted(symbols.items()), 1):
        parts = {(d - D.BBO_FROM).days: D.bbo_day(conn, symbol, d) for d in present}
        bid, ask = D.bbo_grid(parts, len(days))
        have = ~np.isnan(bid)
        symbol_seconds += int(have.sum())
        for i, d in enumerate(days):
            seconds[d.toordinal()] |= have[i * 86400:(i + 1) * 86400]
        frame = D.minute_frame(symbol, D.BBO_FROM - D.DAY, D.BBO_TO)
        rolled = D.volume_24h(frame)
        # at the end of second i the last closed bar is the one that opened 60 s or more before i + 1
        minute = (np.arange(bid.size) + 1 + 86400) // 60 - 1
        volume = rolled[minute]
        evaluate(bags, TRIALS, (bid + ask) / 2.0, ask, bid, volume, day_of, step_s=1, cost=FEE_BPS)
        log(f"[{k}/{len(symbols)}] {symbol}: {len(present)} days, {have.sum() / 3600:.1f} h of quotes")
    coverage = [(datetime.fromordinal(d).date().isoformat(), int(x.sum())) for d, x in seconds.items()]
    return bags, coverage, len(symbols), symbol_seconds


def kline_sample(log=print):
    start, end = D.KLINE_FROM - D.DAY, D.KLINE_TO
    bags = {t: Bag() for t in KLINE_TRIALS}
    info = []
    for k, symbol in enumerate(D.KLINE_SYMBOLS, 1):
        frame = D.minute_frame(symbol, start, end)
        n = len(frame)
        day_of = start.toordinal() + np.arange(n) // 1440
        close, opened = frame["close"].to_numpy().copy(), frame["open"].to_numpy().copy()
        volume = D.volume_24h(frame)
        warm = 1440
        close[:warm], opened[:warm] = np.nan, np.nan  # the warm-up day is for the volume floor only
        evaluate(bags, KLINE_TRIALS, close, opened, opened, volume, day_of, step_s=60, cost=FEE_BPS + KLINE_SPREAD_BPS)
        bars = int(np.count_nonzero(~np.isnan(close)))
        info.append((symbol, bars))
        log(f"[{k}/{len(D.KLINE_SYMBOLS)}] {symbol}: {bars} bars")
    return bags, info


def fetch():
    conn = connect()
    days = list(D.days(D.BBO_FROM, D.BBO_TO))
    symbols = {}
    for day in days:
        for s in D.bbo_symbols(conn, day):
            symbols.setdefault(s, []).append(day)
    for symbol, present in sorted(symbols.items()):
        for d in present:
            D.bbo_day(conn, symbol, d)
        print(f"quotes {symbol}: {len(present)} days", flush=True)
    conn.close()
    for symbol in sorted(symbols):
        D.minute_frame(symbol, D.BBO_FROM - D.DAY, D.BBO_TO)
        print(f"volume klines {symbol}", flush=True)
    for symbol in D.KLINE_SYMBOLS:
        D.minute_frame(symbol, D.KLINE_FROM - D.DAY, D.KLINE_TO)
        print(f"klines {symbol}", flush=True)


def _split(bag, lo=None, hi=None):
    net, mid, day, side = bag.arrays()
    keep = np.ones(net.size, dtype=bool)
    if lo is not None:
        keep &= day >= lo.toordinal()
    if hi is not None:
        keep &= day < hi.toordinal()
    return net[keep], mid[keep], day[keep], side[keep]


def _row(sample, trial, bag, part, q=""):
    net, mid, day, side = part
    s = S.summarize(net, day)
    f = lambda v: "" if np.isnan(v) else f"{v:.2f}"
    one = lambda v: f(float(v.mean())) if v.size else ""
    w, x, h = trial
    return [sample, w, x * 100, h // 60, s.n, s.days, f(s.mean), f(s.lo), f(s.hi), f(s.hit), f"{s.p:.4f}", q,
            one(mid), int((side > 0).sum()), one(net[side > 0]), int((side < 0).sum()), one(net[side < 0]),
            bag.dropped_gap, bag.dropped_window, bag.below_volume], s


HEADER = ["sample", "window_s", "threshold_pct", "horizon_min", "n", "days", "mean_net_bps", "ci_lo", "ci_hi",
          "hit_rate", "p_one_sided", "q_bh", "mean_mid_bps", "n_up", "net_up_bps", "n_down", "net_down_bps",
          "dropped_gap", "dropped_window", "below_volume"]


def report(bbo, kline):
    table, summaries = [], {"train": {}, "test": {}, "pooled": {}, "kline": {}}
    test_q = dict(zip(TRIALS, S.q_values([S.summarize(*_split(bbo[t], lo=TEST_FROM)[0:3:2]) for t in TRIALS])))
    for sample, lo, hi in (("train", None, TEST_FROM), ("test", TEST_FROM, None), ("pooled", None, None)):
        for t in TRIALS:
            row, s = _row(sample, t, bbo[t], _split(bbo[t], lo, hi), f"{test_q[t]:.4f}" if sample == "test" else "")
            table.append(row)
            summaries[sample][t] = s
    kline_q = dict(zip(KLINE_TRIALS, S.q_values([S.summarize(*_split(kline[t])[0:3:2]) for t in KLINE_TRIALS])))
    for t in KLINE_TRIALS:
        row, s = _row("kline", t, kline[t], _split(kline[t]), f"{kline_q[t]:.4f}")
        table.append(row)
        summaries["kline"][t] = s
    word, passed = S.verdict(TRIALS, summaries["train"], summaries["test"], summaries["pooled"], summaries["kline"])
    return table, word, passed


def write_csv(path, header, table):
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w", newline="", encoding="utf-8") as f:
        w = csv.writer(f, lineterminator="\n")
        w.writerow(header)
        w.writerows(table)


def main(argv):
    if "--fetch" in argv:
        fetch()
        return
    conn = connect()
    bbo, coverage, n_symbols, symbol_seconds = bbo_sample(conn)
    conn.close()
    kline, info = kline_sample()
    table, word, passed = report(bbo, kline)
    write_csv(RESULTS / "trials.csv", HEADER, table)
    write_csv(RESULTS / "coverage_quotes.csv", ["day", "seconds_with_any_quote"], coverage)
    write_csv(RESULTS / "coverage_klines.csv", ["symbol", "bars"], info)
    print(f"symbols {n_symbols}, symbol-hours of quotes {symbol_seconds / 3600:.0f}, "
          f"covered hours {sum(s for _, s in coverage) / 3600:.1f}")
    print(f"VERDICT: {word}; passing trials: {passed}")


if __name__ == "__main__":
    main(sys.argv[1:])
