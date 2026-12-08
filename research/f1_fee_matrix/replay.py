#!/usr/bin/env python3
"""F1-08: MM fee-tier matrix. Replays a passive touch quoter over recorded `pf_book` + `pf_trades`.

Fill rules = the screener's (`crates/bot_core/src/screener/metrics.rs`, itself the S4-L01 queue model):
one order of $q per side at the touch, back of the displayed queue; a new touch price = re-join; a print
at our price eats the queue first, a print through it fills us, both capped at the print and our remainder.
Edge = signed (mid - fill px); markout(h) = signed mid move over h; net = edge + markout - maker fee.
Optional `latency_ms`: a re-quote takes effect that long after the snapshot (the old order stays until then).
Exchange timestamps on both streams. Recording holes (> GAP_MS between books) reset the quoter.

usage: python replay.py            # writes out/instruments.csv and out/hourly.csv
"""
import io
import sys
from bisect import bisect_right
from pathlib import Path

import numpy as np
import pandas as pd

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "common"))
import mmdb  # noqa: E402

OUT = Path(__file__).parent / "out"
T0, T1 = "2026-12-07 01:48+00", "2026-12-08 03:00+00"
GAP_MS = 10_000
HORIZONS = (5_000, 30_000)
RUNS = (("base", 100.0, 0), ("lat250", 100.0, 250), ("q1000", 1000.0, 0))


def simulate(bt, bb, bq, ba, aq, tt, tp, tq, buy, quote_usd, cs=1.0, latency_ms=0):
    """One continuous segment. Lists, sorted by time; sizes in venue units, `cs` = base per unit.

    Returns fills as (ts, sign, px, qty, mid, print_index)."""
    fills = []
    orders = [None, None]  # [bid, ask], each [px, remaining, queue]
    ti, n = 0, len(tt)
    pending = None  # (effective_ts, book index)
    mid = 0.0

    def requote(i):
        for s, (touch, size) in enumerate(((bb[i], bq[i]), (ba[i], aq[i]))):
            o = orders[s]
            if o is not None and o[1] > 0 and abs(o[0] - touch) <= 1e-9 * touch:
                o[2] = min(o[2], size)
            else:
                orders[s] = [touch, quote_usd / (touch * cs), size]

    for i in range(len(bt)):
        t_book = bt[i]
        while ti < n and tt[ti] <= t_book:
            t = tt[ti]
            if pending is not None and pending[0] < t:
                requote(pending[1])
                pending = None
            if i > 0:
                s = 1 if buy[ti] else 0  # a taker buy hits our ask
                o = orders[s]
                if o is not None and o[1] > 0:
                    px, qty = tp[ti], tq[ti]
                    through = px > o[0] if s else px < o[0]
                    q = 0.0
                    if through:
                        q = min(qty, o[1])
                    elif abs(px - o[0]) <= 1e-9 * o[0]:
                        eat = min(o[2], qty)
                        o[2] -= eat
                        q = min(qty - eat, o[1])
                    if q > 0:
                        o[1] -= q
                        fills.append((t, -1 if s else 1, o[0], q, mid, ti))
            ti += 1
        if pending is not None and pending[0] <= t_book:
            requote(pending[1])
            pending = None
        if 0 < bb[i] < ba[i]:
            mid = (bb[i] + ba[i]) / 2
            if latency_ms:
                if pending is None:
                    pending = (t_book + latency_ms, i)
            else:
                requote(i)
        else:
            orders = [None, None]
            pending = None
    return fills


def markouts(fills, bt, mids, horizons=HORIZONS):
    """Per fill: signed markout in bps for every horizon (NaN when it ends after the segment)."""
    end = bt[-1]
    out = np.full((len(fills), len(horizons)), np.nan)
    for k, (t, sign, _px, _q, mid, _i) in enumerate(fills):
        for j, h in enumerate(horizons):
            if t + h <= end:
                out[k, j] = sign * (mids[bisect_right(bt, t + h) - 1] - mid) / mid * 1e4
    return out


def segments(books):
    cut = np.flatnonzero(np.diff(books.t.to_numpy()) > GAP_MS) + 1
    for idx in np.split(np.arange(len(books)), cut):
        if len(idx) >= 60:
            yield books.iloc[idx[0]:idx[-1] + 1]


def run_instrument(books, trades, cs, quote_usd, latency_ms):
    """All segments -> (fills frame, recorded hours, traded volume USD)."""
    rows, hours, volume = [], 0.0, 0.0
    tt_all = trades.t.to_numpy()
    for seg in segments(books):
        bt = seg.t.tolist()
        lo, hi = np.searchsorted(tt_all, bt[0], "right"), np.searchsorted(tt_all, bt[-1], "right")
        tr = trades.iloc[lo:hi]
        fills = simulate(bt, seg.bp.tolist(), seg.bq.tolist(), seg.ap.tolist(), seg.aq.tolist(), tr.t.tolist(),
                         tr.px.tolist(), tr.qty.tolist(), tr.buy.tolist(), quote_usd, cs, latency_ms)
        hours += (bt[-1] - bt[0]) / 3.6e6
        volume += float((tr.px * tr.qty).sum()) * cs
        if not fills:
            continue
        mids = ((seg.bp + seg.ap) / 2).tolist()
        mk = markouts(fills, bt, mids)
        f = pd.DataFrame(fills, columns=["t", "sign", "px", "qty", "mid", "i"])
        f["usd"] = f.px * f.qty * cs
        f["edge"] = f.sign * (f.mid - f.px) / f.mid * 1e4
        f["mk5"], f["mk30"] = mk[:, 0], mk[:, 1]
        rows.append(f)
    cols = ["t", "sign", "px", "qty", "mid", "i", "usd", "edge", "mk5", "mk30"]
    return (pd.concat(rows, ignore_index=True) if rows else pd.DataFrame(columns=cols)), hours, volume


def sums(f):
    """Notional-weighted sums, so any grouping aggregates exactly."""
    w5, w30 = f.usd.where(f.mk5.notna(), 0.0), f.usd.where(f.mk30.notna(), 0.0)
    return {
        "fills": len(f), "fill_usd": f.usd.sum(), "edge_sum": (f.edge * f.usd).sum(),
        "w5": w5.sum(), "mk5_sum": (f.mk5 * w5).sum(), "rs5_sum": ((f.edge + f.mk5) * w5).sum(),
        "w30": w30.sum(), "mk30_sum": (f.mk30 * w30).sum(), "rs30_sum": ((f.edge + f.mk30) * w30).sum(),
    }


def copy_frame(conn, sql, params):
    with conn.cursor() as cur:
        q = cur.mogrify(sql, params).decode()
        buf = io.StringIO()
        cur.copy_expert(f"COPY ({q}) TO STDOUT WITH CSV HEADER", buf)
    buf.seek(0)
    return pd.read_csv(buf)


def load(conn, venue, symbol, t0=T0, t1=T1):
    p = (venue, symbol, t0, t1)
    where = "WHERE venue=%s AND symbol=%s AND ts>=%s AND ts<%s"
    books = copy_frame(conn, "SELECT (extract(epoch from ts)*1000)::bigint AS t, bid_px[1] AS bp, bid_sz[1] AS bq, "
                       f"ask_px[1] AS ap, ask_sz[1] AS aq FROM pf_book {where} AND array_length(bid_px,1)>0 "
                       "AND array_length(ask_px,1)>0 ORDER BY ts", p)
    trades = copy_frame(conn, "SELECT (extract(epoch from ts)*1000)::bigint AS t, px, qty, (side='buy')::int AS buy "
                        f"FROM pf_trades {where} ORDER BY ts", p)
    return books, trades


def main():
    OUT.mkdir(exist_ok=True)
    conn = mmdb.connect()
    inst = copy_frame(conn, "SELECT venue, symbol, liquidity_class AS cls, contract_size::float8 AS cs "
                      "FROM platform_instruments WHERE record_mode=%s ORDER BY venue, symbol", ("full",))
    rows, hourly = [], []
    for r in inst.itertuples():
        books, trades = load(conn, r.venue, r.symbol)
        spread = float(((books.ap - books.bp) / ((books.ap + books.bp) / 2) * 1e4).median())
        cs = r.cs if r.venue == "okx_swap" else 1.0  # OKX sizes are contracts, the others base units
        for name, q, lat in RUNS:
            f, hours, volume = run_instrument(books, trades, cs, q, lat)
            key = {"run": name, "venue": r.venue, "symbol": r.symbol, "cls": r.cls}
            rows.append({**key, "quote_usd": q, "hours": hours, "volume_usd": volume, "spread_bps": spread, **sums(f)})
            if len(f):
                for h, g in f.groupby(f.t // 3_600_000):
                    hourly.append({**key, "hour": int(h), **sums(g)})
        print(r.venue, r.symbol, f"books={len(books)} trades={len(trades)}", flush=True)
    conn.close()
    pd.DataFrame(rows).to_csv(OUT / "instruments.csv", index=False)
    pd.DataFrame(hourly).to_csv(OUT / "hourly.csv", index=False)


if __name__ == "__main__":
    main()
