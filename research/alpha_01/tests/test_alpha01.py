"""ALPHA-01 tests: causality of the features (no lookahead), purge of the walk-forward, the pull arithmetic, models.
Synthetic data only, no database."""
import sys
from pathlib import Path

import numpy as np
import pandas as pd
import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from alpha_01 import data as D  # noqa: E402
from alpha_01 import features as F  # noqa: E402
from alpha_01 import walkforward as W  # noqa: E402
from alpha_01.models import GBM, Ridge  # noqa: E402

L = D.LEVELS


def synth_book(t, mid, rng):
    n = len(t)
    off = (np.arange(L) + 0.5)[None, :] * 0.01
    return {"t": t, "bp": mid[:, None] - off, "ap": mid[:, None] + off,
            "bs": rng.uniform(0.1, 5, (n, L)), "as": rng.uniform(0.1, 5, (n, L))}


def synth_md(seed=0, t0=1_000_000.0, secs=600.0):
    rng = np.random.default_rng(seed)
    md = {}
    for k, pair in enumerate(D.PAIRS):
        tb = t0 + np.sort(rng.uniform(0, secs, int(secs * 4)))
        mid = 100.0 * (k + 1) + np.cumsum(rng.normal(0, 0.01, len(tb)))
        md[f"binance_{pair}_book"] = synth_book(tb, mid, rng)
        tc = t0 + np.sort(rng.uniform(0, secs, int(secs * 4)))
        md[f"coinbase_{pair}_book"] = synth_book(tc, 100.0 * (k + 1) + np.cumsum(rng.normal(0, 0.01, len(tc))), rng)
        tt = t0 + np.sort(rng.uniform(0, secs, int(secs * 20)))
        md[f"binance_{pair}_trades"] = {"t": tt, "px": np.interp(tt, tb, mid), "sz": rng.uniform(0.01, 1, len(tt)),
                                        "buy": (rng.uniform(size=len(tt)) < 0.5).astype(float)}
    return md


def synth_fills(seed=1, t0=1_000_000.0, n=60, pair="eth"):
    rng = np.random.default_rng(seed)
    t = np.sort(t0 + rng.uniform(70, 500, n))
    side = rng.choice([-1, 1], n)
    px = 100.0 + rng.normal(0, 0.05, n)
    return pd.DataFrame({"t": t, "side": side, "price": px, "qty": rng.uniform(0.1, 1, n), "notional": px,
                         "quote_px": np.round(px, 2), "label": "x", "pair": pair})


def perturb_after(md, cut, rng):
    """Copy of md with every row whose ts > cut replaced by garbage (prices, sizes, sides)."""
    out = {}
    for k, v in md.items():
        m = v["t"] > cut
        w = {f: a.copy() for f, a in v.items()}
        for f, a in w.items():
            if f == "t":
                continue
            a[m] = a[m] * rng.uniform(0.5, 1.5, a[m].shape) + (1.0 if f in ("buy",) else 0.0)
            if f == "buy":
                a[m] = rng.integers(0, 2, a[m].shape)
        out[k] = w
    return out


def test_asof_is_last_row_at_or_before():
    t = np.array([1.0, 2.0, 2.0, 3.0])
    assert list(F.asof(t, np.array([0.5, 1.0, 2.0, 2.5, 9.0]))) == [-1, 0, 2, 2, 3]


@pytest.mark.parametrize("pair", D.PAIRS)
def test_features_do_not_look_past_the_cutoff(pair):
    md = synth_md()
    fills = synth_fills(pair=pair)
    base = F.features(fills, md, pair)
    rng = np.random.default_rng(5)
    for i in range(0, len(fills), 7):
        cut = fills["t"].iloc[i] - F.LAG_S
        md2 = perturb_after(md, cut, rng)
        # later fills change too (own state must ignore them): scramble every fill after the cutoff
        f2 = fills.copy()
        later = f2["t"] > cut
        f2.loc[later, "qty"] *= 3.0
        f2.loc[later & (f2.index != i), "side"] *= -1
        got = F.features(f2, md2, pair).iloc[i]
        pd.testing.assert_series_equal(got, base.iloc[i], check_names=False)


def test_features_change_when_data_before_cutoff_changes():
    md = synth_md()
    fills = synth_fills()
    base = F.features(fills, md, "eth")
    md2 = {k: {f: a.copy() for f, a in v.items()} for k, v in md.items()}
    md2["binance_eth_book"]["bs"] *= 2.0
    md2["binance_eth_book"]["bs"][:, 0] *= 3.0
    assert not np.allclose(F.features(fills, md2, "eth")["imb1"], base["imb1"])


def test_targets_are_signed_markouts_from_later_books():
    md = synth_md()
    fills = synth_fills()
    Y = F.targets(fills, md, "eth", horizons=(1.0,), t_end=1_000_400.0)
    B = md["binance_eth_book"]
    mid = (B["bp"][:, 0] + B["ap"][:, 0]) / 2
    for i in (0, 10, 30):
        t, s, px = fills["t"][i], fills["side"][i], fills["price"][i]
        m1 = mid[np.searchsorted(B["t"], t + 1.0, "right") - 1]
        me = mid[np.searchsorted(B["t"], 1_000_400.0, "right") - 1]
        assert Y["mk_1.0"][i] == pytest.approx(s * (m1 / px - 1) * 1e4)
        assert Y["mk_end"][i] == pytest.approx(s * (me / px - 1) * 1e4)


def test_mk_end_sums_to_the_gross_pnl_marked_at_mid():
    md = synth_md()
    fills = synth_fills()
    fills["notional"] = fills["price"] * fills["qty"]
    te = 1_000_550.0
    Y = F.targets(fills, md, "eth", horizons=(1.0,), t_end=te)
    B = md["binance_eth_book"]
    me = ((B["bp"][:, 0] + B["ap"][:, 0]) / 2)[np.searchsorted(B["t"], te, "right") - 1]
    pnl = np.sum(fills["side"] * fills["qty"] * (me - fills["price"]))
    assert np.sum(fills["notional"] * Y["mk_end"]) / 1e4 == pytest.approx(pnl)


def test_ofi_level1_by_hand():
    b = {"t": np.array([0.0, 1.0, 2.0]), "bp": np.zeros((3, L)), "ap": np.zeros((3, L)), "bs": np.ones((3, L)),
         "as": np.ones((3, L))}
    b["bp"][:, 0] = [10, 10, 11]
    b["ap"][:, 0] = [12, 12, 12]
    b["bs"][:, 0] = [5, 7, 2]
    b["as"][:, 0] = [4, 4, 1]
    d = F.book_arrays(b)
    # step 1: bid same price 7 - 5 = +2; ask same price -(4) + 4 = 0 -> 2. step 2: bid up -> +2; ask same -1 + 4 = +3 -> 5
    assert list(np.diff(d["ofi1_cum"])) == [0.0, 2.0, 5.0]


def test_own_state_uses_earlier_fills_only():
    f = pd.DataFrame({"t": [10.0, 10.1, 20.0], "side": [1, 1, -1], "price": [100.0, 100.0, 100.0], "qty": [1.0, 2.0, 1.0]})
    o = F.own_feats(f, f["t"].to_numpy() - F.LAG_S)
    assert list(o["own_pos"]) == [0.0, 0.0, 300.0]  # the 10.1 fill is 0.1 s after the first, inside the lag
    assert list(o["own_n5"]) == [0.0, 0.0, 0.0]


def test_quote_price_is_rounded_away_from_the_impact(tmp_path, monkeypatch):
    d = tmp_path / "base_eth_10000" / "dx"
    d.mkdir(parents=True)
    (d / "fills.csv").write_text("ts,client_id,instrument,side,price,qty,role,fee,remaining\n"
                                 "2026-11-23T02:45:58.210546Z,a,i,sell,1703.030686,0.2,maker,0,0\n"
                                 "2026-11-23T02:45:59.000000Z,b,i,buy,1703.051,0.1,maker,0,0\n")
    (d / "summary.json").write_text('{"from":"2026-11-23T02:30:00Z","to":"2026-11-23T09:00:05Z","equity":"9990",'
                                    '"deposit":"10000","fees":"1","notional":"100","fills":2,'
                                    '"stats":{"markouts":{"5":{"bps":"-1"}}}}')
    monkeypatch.setenv("ALPHA01_RUNS_DEV", str(tmp_path))
    f, m = D.load_fills("dx", "eth")
    assert list(f["quote_px"].round(2)) == [1703.04, 1703.05]
    assert f["t"].iloc[0] == pytest.approx(1795401958.210546, abs=1e-6)
    assert m["gross_usd"] == pytest.approx(-9.0)


def frame(days, per=50, seed=0):
    rng = np.random.default_rng(seed)
    rows = []
    for k, dd in enumerate(days):
        t = dd * 86400 + 3600 * 3 + np.sort(rng.uniform(0, 6 * 3600, per))
        rows.append(pd.DataFrame({"t": t, "label": f"w{k}", "pair": "eth", "notional": 100.0,
                                  "x_a": rng.normal(size=per), "y": rng.normal(size=per)}))
    return pd.concat(rows, ignore_index=True)


def test_split_purges_and_keeps_the_past_only():
    df = frame([10, 11, 12])
    tr, te = W.split(df, 12)
    assert (W.day(tr["t"]) < 12).all() and (W.day(te["t"]) == 12).all()
    assert tr["t"].max() + W.MAXH <= te["t"].min() - W.PURGE_S


def test_split_drops_training_rows_inside_the_purge_gap():
    df = frame([10, 11])
    first = df.loc[W.day(df["t"]) == 11, "t"].min()
    extra = pd.DataFrame({"t": [first - 100.0], "label": ["w0"], "pair": ["eth"], "notional": [100.0], "x_a": [0.0],
                          "y": [0.0]})
    tr, _ = W.split(pd.concat([df, extra], ignore_index=True), 11)
    assert tr["t"].max() < first - W.PURGE_S


def test_walk_predictions_ignore_the_test_day_targets():
    df = frame([10, 11, 12], per=400)
    df["y"] = df["x_a"] * 2.0
    a = W.walk(df, ["x_a"], "y", "ridge")
    df2 = df.copy()
    df2.loc[W.day(df2["t"]) == 12, "y"] = 1e6
    b = W.walk(df2, ["x_a"], "y", "ridge", days=[12])
    assert np.allclose(a.loc[W.day(a["t"]) == 12, "pred"].to_numpy(), b["pred"].to_numpy())


def test_pull_table_by_hand():
    oos = pd.DataFrame({"label": "w", "pair": "eth", "t": 86400.0 * 5, "notional": [1.0, 1.0, 2.0],
                        "mk": [-4.0, 1.0, 1.0], "pred": [-3.0, 0.5, 0.5]})
    t = W.pull_table(oos, "mk", {"neg": lambda g: g["pred"].to_numpy() < 0})
    # all = (-4 + 1 + 2) / 4 = -0.25; kept = 3 / 3 = 1; d = 1.25; pulled 1/4; oracle pulls the same fill
    assert t["d_mean"][0] == pytest.approx(1.25)
    assert t["pulled"][0] == pytest.approx(0.25)
    assert t["oracle"][0] == pytest.approx(1.25)


def test_ridge_recovers_a_linear_rule_and_its_spec_reproduces_it():
    rng = np.random.default_rng(3)
    X = rng.normal(size=(5000, 3))
    y = 1.0 + 2.0 * X[:, 0] - 0.5 * X[:, 2] + rng.normal(0, 0.1, 5000)
    m = Ridge(1e-6).fit(X, y, np.ones(5000))
    p = m.predict(X)
    assert np.corrcoef(p, y)[0, 1] > 0.99
    s = m.spec(["a", "b", "c"])
    z = np.clip((X - [f["mu"] for f in s["features"]]) / [f["sd"] for f in s["features"]], -5, 5)
    assert np.allclose(s["intercept"] + z @ [f["coef"] for f in s["features"]], p)


def test_gbm_fits():
    rng = np.random.default_rng(4)
    X = rng.normal(size=(4000, 2))
    y = np.where(X[:, 0] > 0, 3.0, -3.0) + rng.normal(0, 0.5, 4000)
    m = GBM().fit(X, y, np.ones(4000))
    assert np.corrcoef(m.predict(X), y)[0, 1] > 0.9
