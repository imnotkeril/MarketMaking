#!/usr/bin/env python3
"""F1-08 checks: (1) the replay on the S4-L01 Gate recording, (2) on the Binance spot recording of the same
hours (S4-H01 majors), (3) screener samples (spot venues, per liquidity of the coin) for the retail column."""
import warnings

import pandas as pd

import replay

warnings.filterwarnings("ignore")


def md_load(conn, venue, sym, t0, t1):
    p = (venue, sym, t0, t1)
    w = "WHERE venue=%s AND symbol=%s AND recv_ts>=%s AND recv_ts<%s"
    b = replay.copy_frame(conn, "SELECT (extract(epoch from recv_ts)*1000)::bigint AS t, bid_px[1]::float8 AS bp, "
                          f"bid_sz[1]::float8 AS bq, ask_px[1]::float8 AS ap, ask_sz[1]::float8 AS aq FROM md_book {w} "
                          "AND array_length(bid_px,1)>0 AND array_length(ask_px,1)>0 ORDER BY recv_ts", p)
    b = b.groupby(b.t // 1000, as_index=False).last()  # 1 s cadence, as pf_book / the screener
    tr = replay.copy_frame(conn, "SELECT (extract(epoch from recv_ts)*1000)::bigint AS t, price::float8 AS px, "
                           f"size::float8 AS qty, (side='BUY')::int AS buy FROM md_trades {w} ORDER BY recv_ts", p)
    return b, tr


def main():
    conn = replay.mmdb.connect()
    sets = [("gate", s, "2026-12-05 18:49+00", "2026-12-05 22:41+00") for s in ("MEME/USDT", "XTEN/USDT", "ELIZAOS/USDT", "BTC/USDT")]
    sets += [("binance", s, "2026-12-07 01:48+00", "2026-12-07 15:22+00") for s in ("BTC/USDT", "ETH/USDT")]
    for venue, sym, t0, t1 in sets:
        b, tr = md_load(conn, venue, sym, t0, t1)
        f, hours, _ = replay.run_instrument(b, tr, 1.0, 100.0, 0)
        s = replay.sums(f)
        print(f"{venue:8} {sym:13} h={hours:5.1f} books={len(b)} trades={len(tr)} fills={s['fills']} "
              f"edge={s['edge_sum'] / s['fill_usd']:+.2f} pre5={s['rs5_sum'] / s['w5']:+.2f} pre30={s['rs30_sum'] / s['w30']:+.2f}")
    d = replay.copy_frame(conn, "SELECT venue, symbol, count(*) windows, sum(window_s) secs, sum(n_fills) fills, sum(fill_usd) fill_usd, "
                          "sum(edge_sum) edge_sum, sum(w5) w5, sum(rs5_sum) rs5, sum(w30) w30, sum(rs30_sum) rs30, avg(fee_bps) fee, "
                          "avg(spread_med_bps) spread, sum(volume_usd)/sum(window_s)*86400 vol_day FROM scr_samples WHERE not trades_lost AND ts > %s "
                          "GROUP BY venue, symbol", ("2026-01-01",))
    r = replay.copy_frame(conn, "SELECT min(ts) a, max(ts) b, count(*) n FROM scr_samples WHERE ts > %s", ("2026-01-01",))
    print(r.to_string(index=False))
    conn.close()
    d = d[d.fills >= 20].copy()
    d["pre5"] = d.rs5 / d.w5
    d["cls"] = pd.cut(d.vol_day, [-1, 20e6, 500e6, 1e15], labels=["T3", "T2", "T1"])
    for (v, c), g in d.groupby(["venue", "cls"], observed=True):
        pooled = g.rs5.sum() / g.w5.sum()
        print(f"scr {v:8} {c} coins={len(g)} fills={int(g.fills.sum())} spread_med={g.spread.median():.1f} "
              f"edge_med={(g.edge_sum / g.fill_usd).median():+.2f} pre5_med={g.pre5.median():+.2f} pre5_pooled={pooled:+.2f} "
              f"pre30_pooled={g.rs30.sum() / g.w30.sum():+.2f} fee={g.fee.median():.1f} net_pos={(g.pre5 > g.fee).sum()}")
    maj = d[d.symbol.str.match(r"^(BTC|ETH)_?/?USDT$")]
    print(maj[["venue", "symbol", "windows", "fills", "spread", "pre5"]].to_string(index=False))


if __name__ == "__main__":
    main()
