"""ALPHA-01 features and targets, causal by construction.

Every feature of a fill at time t is computed from rows with venue ts <= c = t - LAG_S only (`asof`: last row at or
before the cutoff). LAG_S = 0.16 s = 80 ms market data + 80 ms cancel latency of the BIG-05 instance: a quote can be
pulled in time only on information that old. Targets look at rows after t. `tests/test_alpha01.py` asserts both
(perturbing every row after the cutoff must leave the features unchanged).

Directional features are multiplied by the fill side (+1 buy, -1 sell): positive = the market moves our way.
"""
import numpy as np
import pandas as pd

LAG_S = 0.16
HORIZONS = (0.1, 1.0, 5.0, 30.0, 60.0)  # markout / mid-move horizons, seconds
EPS = 1e-12


def asof(t, q):
    """Index of the last row with t <= q (-1 when none). `t` sorted ascending."""
    return np.searchsorted(t, q, side="right") - 1


def _take(a, i):
    """a[i] with i = -1 mapped to nan (no row yet)."""
    out = a[np.clip(i, 0, None)].astype(float)
    out[i < 0] = np.nan
    return out


def _cum(x):
    return np.concatenate([[0.0], np.cumsum(x)])


def _win(cum, t, q, w):
    """Sum of the per-row values whose t lies in (q - w, q], from the cumulative sum `cum` (len(t) + 1)."""
    return cum[asof(t, q) + 1] - cum[asof(t, q - w) + 1]


def book_arrays(b):
    """Per-snapshot derived arrays of one book (dict of t, bp, bs, ap, as with LEVELS columns)."""
    bp, bs, ap, az = b["bp"], b["bs"], b["ap"], b["as"]
    mid = (bp[:, 0] + ap[:, 0]) / 2
    d = {"t": b["t"], "mid": mid}
    d["spread"] = (ap[:, 0] - bp[:, 0]) / mid * 1e4
    micro = (bp[:, 0] * az[:, 0] + ap[:, 0] * bs[:, 0]) / (bs[:, 0] + az[:, 0] + EPS)
    d["micro"] = (micro - mid) / mid * 1e4
    for k in (1, 3, 10):
        sb, sa = bs[:, :k].sum(1), az[:, :k].sum(1)
        d[f"imb{k}"] = (sb - sa) / (sb + sa + EPS)
    d["depth5"] = bs[:, :5].sum(1) + az[:, :5].sum(1)
    d["bs1"], d["as1"] = bs[:, 0], az[:, 0]
    # Cont-Kukanov-Stoikov order flow imbalance per level, step n-1 -> n (0 on the first row)
    e = np.zeros((len(mid), 5))
    if len(mid) > 1:
        for m in range(5):
            b0, b1, s0, s1 = bp[:-1, m], bp[1:, m], bs[:-1, m], bs[1:, m]
            a0, a1, z0, z1 = ap[:-1, m], ap[1:, m], az[:-1, m], az[1:, m]
            e[1:, m] = s1 * (b1 >= b0) - s0 * (b1 <= b0) - z1 * (a1 <= a0) + z0 * (a1 >= a0)
    e = np.nan_to_num(e)
    d["ofi1_cum"] = _cum(e[:, 0])
    d["ofi5_cum"] = _cum(e.sum(1))
    lr = np.zeros(len(mid))
    lr[1:] = np.diff(np.log(mid)) * 1e4
    d["rv_cum"] = _cum(lr ** 2)
    return d


def trade_arrays(tr):
    n = tr["px"] * tr["sz"]
    s = np.where(tr["buy"] > 0, 1.0, -1.0)
    return {"t": tr["t"], "px": tr["px"], "side": s, "n_cum": _cum(n), "sn_cum": _cum(s * n),
            "c_cum": _cum(np.ones_like(n))}


def book_feats(B, c, side, pre):
    """Own-book features at cutoffs c (array), signed by side."""
    i = asof(B["t"], c)
    mid = _take(B["mid"], i)
    f = {}
    f[f"{pre}spread"] = _take(B["spread"], i)
    f[f"{pre}micro"] = side * _take(B["micro"], i)
    for k in (1, 3, 10):
        f[f"{pre}imb{k}"] = side * _take(B[f"imb{k}"], i)
    dep = _take(B["depth5"], i)
    for w in (0.5, 2.0, 10.0):
        f[f"{pre}ofi1_{w}"] = side * _win(B["ofi1_cum"], B["t"], c, w) / (dep + EPS)
        f[f"{pre}ofi5_{w}"] = side * _win(B["ofi5_cum"], B["t"], c, w) / (dep + EPS)
    for w in (0.5, 2.0, 10.0, 60.0):
        f[f"{pre}ret_{w}"] = side * (mid / _take(B["mid"], asof(B["t"], c - w)) - 1) * 1e4
    for w in (5.0, 30.0):
        f[f"{pre}rv_{w}"] = np.sqrt(np.maximum(_win(B["rv_cum"], B["t"], c, w), 0))
    # queue depletion: change of the touch size on our side (bid for a buy) and on the far side over 1 s
    j = asof(B["t"], c - 1.0)
    own = np.where(side > 0, _take(B["bs1"], i), _take(B["as1"], i))
    own0 = np.where(side > 0, _take(B["bs1"], j), _take(B["as1"], j))
    far = np.where(side > 0, _take(B["as1"], i), _take(B["bs1"], i))
    far0 = np.where(side > 0, _take(B["as1"], j), _take(B["bs1"], j))
    f[f"{pre}q_own"] = (own - own0) / (own + own0 + EPS)
    f[f"{pre}q_far"] = (far - far0) / (far + far0 + EPS)
    f[f"{pre}age"] = c - _take(B["t"], i)
    return f, mid


def trade_feats(T, c, side, pre, mid):
    f = {}
    for w in (0.25, 1.0, 5.0, 30.0):
        tot = _win(T["n_cum"], T["t"], c, w)
        f[f"{pre}flow_{w}"] = side * _win(T["sn_cum"], T["t"], c, w) / (tot + EPS)
        if w in (1.0, 30.0):
            f[f"{pre}lnot_{w}"] = np.log1p(tot)
            f[f"{pre}lcnt_{w}"] = np.log1p(_win(T["c_cum"], T["t"], c, w))
    k = asof(T["t"], c)
    f[f"{pre}last_side"] = side * _take(T["side"], k)
    f[f"{pre}last_dt"] = np.log1p(np.clip(c - _take(T["t"], k), 0, None))
    f[f"{pre}last_px"] = side * (_take(T["px"], k) / mid - 1) * 1e4
    return f


def own_feats(fills, c):
    """Our own state, known to the bot: position (from earlier fills only), recent fill count, time since last fill."""
    t, s, q = fills["t"].to_numpy(), fills["side"].to_numpy(), fills["qty"].to_numpy()
    k = asof(t, c)  # fills at or before the cutoff
    pos_cum = _cum(s * q * fills["price"].to_numpy())
    pos = pos_cum[k + 1]
    cnt = _cum(np.ones(len(t)))
    return {"own_pos": pos, "own_n5": cnt[k + 1] - cnt[asof(t, c - 5.0) + 1],
            "own_last_dt": np.log1p(np.clip(c - _take(t, k), 0, 600))}


def features(fills, md, pair, lag=LAG_S, groups=("own", "trades", "cross", "venue", "self")):
    """Feature frame for the fills of one pair of one window. `md` from data.market (raw) or prepared() (derived)."""
    other = "btc" if pair == "eth" else "eth"
    P = md if "_prep" in md else prepare(md)
    t = fills["t"].to_numpy()
    side = fills["side"].to_numpy().astype(float)
    c = t - lag
    f, mid = book_feats(P[f"binance_{pair}_book"], c, side, "")
    f["quote_dist"] = side * (mid - fills["quote_px"].to_numpy()) / mid * 1e4
    f["side"] = side
    f["is_btc"] = np.full(len(t), float(pair == "btc"))
    if "trades" in groups:
        f.update(trade_feats(P[f"binance_{pair}_trades"], c, side, "", mid))
    if "cross" in groups:
        Bo = P[f"binance_{other}_book"]
        i = asof(Bo["t"], c)
        mo = _take(Bo["mid"], i)
        for w in (0.5, 2.0, 10.0):
            f[f"x_ret_{w}"] = side * (mo / _take(Bo["mid"], asof(Bo["t"], c - w)) - 1) * 1e4
        f["x_imb3"] = side * _take(Bo["imb3"], i)
        f["x_ofi5_2.0"] = side * _win(Bo["ofi5_cum"], Bo["t"], c, 2.0) / (_take(Bo["depth5"], i) + EPS)
        To = P[f"binance_{other}_trades"]
        for w in (1.0, 5.0):
            f[f"x_flow_{w}"] = side * _win(To["sn_cum"], To["t"], c, w) / (_win(To["n_cum"], To["t"], c, w) + EPS)
    if "venue" in groups:
        Bc = P[f"coinbase_{pair}_book"]
        i = asof(Bc["t"], c)
        mc = _take(Bc["mid"], i)
        f["cb_dev"] = side * (mc / mid - 1) * 1e4
        for w in (2.0, 10.0):
            f[f"cb_ret_{w}"] = side * (mc / _take(Bc["mid"], asof(Bc["t"], c - w)) - 1) * 1e4
        f["cb_imb1"] = side * _take(Bc["imb1"], i)
    if "own" in groups:
        o = own_feats(fills, c)
        f["own_pos"] = side * o["own_pos"] / 5000.0  # max_position_usd of the instance
        f["own_n5"] = o["own_n5"]
        f["own_last_dt"] = o["own_last_dt"]
    return pd.DataFrame(f)


def targets(fills, md, pair, horizons=HORIZONS, t_end=None):
    """Signed markout (from the fill price) and signed mid move (from the mid at the fill) per horizon, in bps;
    `mk_end`: markout to the mid at `t_end` (run end; default the last book): the fill's exact share of the run's
    gross PnL marked at mid, so removing a fill changes the run's gross by exactly its mk_end x notional."""
    P = md if "_prep" in md else prepare(md)
    B = P[f"binance_{pair}_book"]
    t = fills["t"].to_numpy()
    side = fills["side"].to_numpy().astype(float)
    px = fills["price"].to_numpy()
    m0 = _take(B["mid"], asof(B["t"], t))
    out = {}
    for h in horizons:
        mh = _take(B["mid"], asof(B["t"], t + h))
        out[f"mk_{h}"] = side * (mh / px - 1) * 1e4
        out[f"dm_{h}"] = side * (mh / m0 - 1) * 1e4
    m_end = B["mid"][-1] if t_end is None else _take(B["mid"], asof(B["t"], np.array([t_end])))[0]
    out["mk_end"] = side * (m_end / px - 1) * 1e4
    out["spread_cap"] = side * (m0 / px - 1) * 1e4
    return pd.DataFrame(out)


def prepare(md):
    P = {"_prep": True}
    for k, v in md.items():
        if k == "_prep":
            continue
        P[k] = book_arrays(v) if k.endswith("_book") else trade_arrays(v)
    return P
