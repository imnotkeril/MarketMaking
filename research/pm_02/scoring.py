"""Polymarket liquidity-rewards scoring, vectorised (docs.polymarket.com/programs/liquidity-rewards, read 2026-12-22).

- An order within `v` cents of the size-cutoff-adjusted midpoint scores S = ((v - s) / v)^2 x size, `s` = its distance
  from that midpoint in cents (in-game multiplier b = 1 for our markets).
- Q_one = scores of the YES bids (+ NO asks), Q_two = scores of the YES asks (+ NO bids): the unified YES book.
- Q_min = max(min(Q1, Q2), max(Q1, Q2) / c), c = 3.0 on all markets, when the midpoint is in [0.10, 0.90];
  else min(Q1, Q2).
- Once a minute at a random second each maker's share is Q_min / sum of all makers' Q_min; an epoch is one UTC day
  (up to 1,440 samples), reward = pool x sum(shares) / sum over makers of their summed shares (= pool x mean share when
  every sample scores somebody). The minimum payout is $1.

The recorded book is aggregated by price level, so the crowd's split into makers is unknown. With A = crowd Q_one,
B = crowd Q_two and f(a, b) = max(min(a, b), max(a, b) / c) per maker:
- `crowd_one(A, B)` = f(A, B): the whole crowd as ONE maker (what pm_bot logs as crowd_q);
- `crowd_hi(A, B)` = min + (max - min) / c: the largest possible sum of f over any split (a balanced maker plus
  one-sided makers), since f <= (2 min + max) / 3, which is concave and degree-1 homogeneous;
- `crowd_lo(A, B)` = max((A + B) / 4, max(A, B) / c): the smallest possible sum (every maker skewed exactly 3:1).
Our share = ours / (ours + crowd); crowd_hi gives the pessimistic share, crowd_lo the optimistic one. pm_bot's claim
that crowd_one makes our share a lower bound is wrong in general (crowd_hi >= crowd_one).
"""
import numpy as np

C = 3.0
BAND = (0.10, 0.90)


def order_score(dist_c, size, v_c):
    """S x size for orders `dist_c` cents from the adjusted mid (arrays broadcast). Outside [0, v) -> 0."""
    dist_c = np.asarray(dist_c, dtype=float)
    size = np.asarray(size, dtype=float)
    v_c = np.asarray(v_c, dtype=float)
    d = np.where(dist_c > -1e-9, np.maximum(dist_c, 0.0), dist_c)
    ok = (d >= 0.0) & (d < v_c) & (v_c > 0) & np.isfinite(size)
    s = np.where(ok, ((v_c - d) / np.where(v_c > 0, v_c, 1.0)) ** 2 * np.nan_to_num(size), 0.0)
    return s


def side_scores(px, sz, mid, v_c, bid):
    """Score of padded level arrays px/sz (n, L; NaN = no level) against mid (n,) and v_c (n,): sum over levels."""
    px = np.asarray(px, dtype=float)
    mid = np.asarray(mid, dtype=float)[:, None]
    dist = (mid - px if bid else px - mid) * 100.0
    s = order_score(np.where(np.isfinite(px), dist, -1.0), np.nan_to_num(np.asarray(sz, dtype=float)),
                    np.asarray(v_c, dtype=float)[:, None])
    return s.sum(axis=1)


def in_band(mid):
    mid = np.asarray(mid, dtype=float)
    return (mid >= BAND[0]) & (mid <= BAND[1])


def qmin(q1, q2, mid):
    """Q_min of one maker."""
    q1, q2 = np.asarray(q1, dtype=float), np.asarray(q2, dtype=float)
    lo, hi = np.minimum(q1, q2), np.maximum(q1, q2)
    return np.where(in_band(mid), np.maximum(lo, hi / C), lo)


def crowd_one(a, b, mid):
    return qmin(a, b, mid)


def crowd_hi(a, b, mid):
    """Largest sum of per-maker Q_min the aggregated (a, b) can hide."""
    a, b = np.asarray(a, dtype=float), np.asarray(b, dtype=float)
    lo, hi = np.minimum(a, b), np.maximum(a, b)
    # Out of band only two-sided liquidity scores: the best split is one balanced maker = min(a, b).
    return np.where(in_band(mid), lo + (hi - lo) / C, lo)


def crowd_lo(a, b, mid):
    """Smallest sum of per-maker Q_min the aggregated (a, b) can hide."""
    a, b = np.asarray(a, dtype=float), np.asarray(b, dtype=float)
    # Out of band one-sided makers score 0: all of it can hide in one-sided makers.
    return np.where(in_band(mid), np.maximum((a + b) / 4.0, np.maximum(a, b) / C), 0.0)


def share(ours, crowd):
    ours, crowd = np.asarray(ours, dtype=float), np.asarray(crowd, dtype=float)
    tot = ours + crowd
    return np.where(tot > 0, ours / np.where(tot > 0, tot, 1.0), 0.0)


def adj_mid(bid_px, bid_sz, ask_px, ask_sz, min_size):
    """Size-cutoff-adjusted mid per row: mid of the best bid / ask levels with size >= min_size, else the plain mid.
    Arrays (n, L) best level first, NaN padded; min_size (n,)."""
    def first(px, sz):
        ok = np.isfinite(px) & (np.nan_to_num(sz) >= np.asarray(min_size, dtype=float)[:, None])
        idx = np.argmax(ok, axis=1)
        got = ok[np.arange(len(px)), idx]
        return np.where(got, px[np.arange(len(px)), idx], np.nan)
    bb, ba = first(bid_px, bid_sz), first(ask_px, ask_sz)
    plain = (bid_px[:, 0] + ask_px[:, 0]) / 2.0
    adj = (bb + ba) / 2.0
    return np.where(np.isfinite(adj) & (bb < ba), adj, plain)


def pad(arrays, width=10):
    """List of 1-D arrays -> (n, width) float array, NaN padded."""
    out = np.full((len(arrays), width), np.nan)
    for i, a in enumerate(arrays):
        k = min(len(a), width)
        out[i, :k] = a[:k]
    return out
