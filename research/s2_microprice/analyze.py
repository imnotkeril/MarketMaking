"""S2-T03 microprice / OFI research. Usage: python analyze.py (reads data/book_*.csv, writes results.json).

No look-ahead: features at grid time t use only snapshots with ts <= t (last-observation
carry-forward, trailing windows); targets are mid(t+h)-mid(t) and are never used as features.
Train = first 70 % of the time span, test = last 30 %.
"""
from __future__ import annotations

import json
from pathlib import Path

import numpy as np
import pandas as pd
from scipy import stats

D = Path(__file__).parent / "data"
STEP = 0.25  # s grid
HORIZONS = {"1s": 4, "5s": 20}
OFI_WIN = 4  # grid steps (1 s) trailing OFI window
DEPTH_WIN = 240  # grid steps (60 s) trailing mean touch depth
CLIP = 3.0  # |ofi_norm| clip used in the fit


def load(v: str, s: str) -> pd.DataFrame:
    return pd.read_csv(D / f"book_{v}_{s}.csv").dropna(subset=["bp1", "ap1"]).reset_index(drop=True)


def ofi_events(df: pd.DataFrame) -> pd.Series:
    """Cont-Kukanov-Stoikov best-level OFI per snapshot, in base-asset units."""
    bp, bq, ap, aq = (df[c] for c in ("bp1", "bq1", "ap1", "aq1"))
    bp0, bq0, ap0, aq0 = bp.shift(), bq.shift(), ap.shift(), aq.shift()
    e = (np.where(bp >= bp0, bq, 0) - np.where(bp <= bp0, bq0, 0)
         - np.where(ap <= ap0, aq, 0) + np.where(ap >= ap0, aq0, 0))
    out = pd.Series(e, index=df.index)
    out.iloc[0] = 0.0
    return out


def micro_levels(df: pd.DataFrame, n: int) -> pd.Series:
    """Multi-level microprice: vwap_bid(n)*A_depth + vwap_ask(n)*B_depth over total depth."""
    B = sum(df[f"bq{i}"].fillna(0) for i in range(1, n + 1))
    A = sum(df[f"aq{i}"].fillna(0) for i in range(1, n + 1))
    bv = sum(df[f"bp{i}"].fillna(0) * df[f"bq{i}"].fillna(0) for i in range(1, n + 1)) / B
    av = sum(df[f"ap{i}"].fillna(0) * df[f"aq{i}"].fillna(0) for i in range(1, n + 1)) / A
    return (bv * A + av * B) / (A + B)


def grid_idx(ts: np.ndarray, g: np.ndarray) -> np.ndarray:
    return np.searchsorted(ts, g, side="right") - 1  # last snapshot with ts <= t


def features(s: str) -> pd.DataFrame:
    b = load("binance", s)
    b["ofi"] = ofi_events(b)
    b["mid"] = (b.bp1 + b.ap1) / 2
    b["micro"] = (b.bp1 * b.aq1 + b.ap1 * b.bq1) / (b.bq1 + b.aq1)
    b["micro5"] = micro_levels(b, 5)
    b["depth"] = (b.bq1 + b.aq1) / 2
    ts = b.ts.to_numpy()
    g = np.arange(np.ceil(ts[0] / STEP) * STEP, ts[-1], STEP)
    # OFI per bin (t-step, t]: sum events with g[i-1] < ts <= g[i]
    bin_id = np.searchsorted(g, ts, side="left")
    keep = bin_id < len(g)
    ofi_step = np.bincount(bin_id[keep], weights=b.ofi.to_numpy()[keep], minlength=len(g))
    G = b.iloc[np.clip(grid_idx(ts, g), 0, None)][["mid", "micro", "micro5", "depth", "bp1", "ap1", "bq1", "aq1"]].copy()
    G.index = pd.to_datetime(g, unit="s")
    G["ofi_step"] = ofi_step
    G["ofi_1s"] = G.ofi_step.rolling(OFI_WIN).sum()
    G["depth_ref"] = G.depth.rolling(DEPTH_WIN, min_periods=DEPTH_WIN // 2).mean()
    G["ofi_norm"] = G.ofi_1s / G.depth_ref
    G["ofi_norm250"] = G.ofi_step / G.depth_ref
    G["mp_bps"] = (G.micro - G.mid) / G.mid * 1e4
    G["mp5_bps"] = (G.micro5 - G.mid) / G.mid * 1e4
    G["half_spread_bps"] = (G.ap1 - G.bp1) / 2 / G.mid * 1e4
    G["imb"] = (G.bq1 - G.aq1) / (G.bq1 + G.aq1)
    for h, k in HORIZONS.items():
        G[f"y_bn_{h}"] = (G.mid.shift(-k) - G.mid) / G.mid * 1e4
    for v in ("coinbase", "kraken"):
        o = load(v, s)
        omid = ((o.bp1 + o.ap1) / 2).to_numpy()
        m = pd.Series(omid[np.clip(grid_idx(o.ts.to_numpy(), g), 0, None)], index=G.index)
        m[g < o.ts.iloc[0]] = np.nan
        for h, k in HORIZONS.items():
            G[f"y_{v[:2]}_{h}"] = (m.shift(-k) - m) / m * 1e4
        G[f"gap_{v[:2]}_bps"] = (G.mid - m) / m * 1e4  # Binance mid minus venue mid, known at t
    return G.dropna(subset=["ofi_norm", "mp_bps", "mp5_bps"])


def ic(x: pd.Series, y: pd.Series) -> tuple[float, float]:
    d = pd.concat([x, y], axis=1).dropna()
    if len(d) < 100:
        return float("nan"), float("nan")
    return float(stats.spearmanr(d.iloc[:, 0], d.iloc[:, 1])[0]), float(np.corrcoef(d.iloc[:, 0], d.iloc[:, 1])[0, 1])


def ols0(x: np.ndarray, y: np.ndarray) -> float:
    return float((x * y).sum() / (x * x).sum())


def r2(x: np.ndarray, y: np.ndarray, b: float) -> float:
    return float(1 - ((y - b * x) ** 2).sum() / (y**2).sum())  # vs zero forecast


def xc(d: pd.DataFrame) -> np.ndarray:
    return np.clip(d.ofi_norm.to_numpy(), -CLIP, CLIP)


def main() -> None:
    res: dict = {}
    for s in ("ETH", "BTC"):
        G = features(s)
        cut = G.index[int(len(G) * 0.7)]
        tr, te = G[G.index < cut], G[G.index >= cut]
        R: dict = {"rows_grid": len(G), "start": str(G.index[0]), "end": str(G.index[-1]), "split": str(cut),
                   "median_half_spread_bps": float(G.half_spread_bps.median()),
                   "mean_abs_mp_bps": float(G.mp_bps.abs().mean()), "std_ofi_norm": float(G.ofi_norm.std()),
                   "p99_abs_ofi_norm": float(G.ofi_norm.abs().quantile(0.99)), "ic": {}, "fit": {}}
        feats = ["mp_bps", "mp5_bps", "ofi_norm", "ofi_norm250", "imb", "gap_co_bps", "gap_kr_bps"]
        for tgt in ("bn", "co", "kr"):
            for h in HORIZONS:
                col = f"y_{tgt}_{h}"
                for fn in feats:
                    for nm, part in (("train", tr), ("test", te)):
                        sp, pe = ic(part[fn], part[col])
                        R["ic"][f"{col}|{fn}|{nm}"] = {"spearman": sp, "pearson": pe}
        for h in HORIZONS:
            col = f"y_bn_{h}"
            a, b_ = tr.dropna(subset=[col]), te.dropna(subset=[col])
            f: dict = {}
            for fn, xa, xb in (("mp_bps", a.mp_bps.to_numpy(), b_.mp_bps.to_numpy()),
                               ("mp5_bps", a.mp5_bps.to_numpy(), b_.mp5_bps.to_numpy()),
                               ("ofi_norm_clip", xc(a), xc(b_))):
                beta = ols0(xa, a[col].to_numpy())
                f[fn] = {"beta_train": beta, "r2_train": r2(xa, a[col].to_numpy(), beta),
                         "r2_test": r2(xb, b_[col].to_numpy(), beta),
                         "r2_test_beta1": r2(xb, b_[col].to_numpy(), 1.0) if fn.startswith("mp") else None}
            Xa = np.column_stack([a.mp_bps, xc(a)])
            beta = np.linalg.lstsq(Xa, a[col].to_numpy(), rcond=None)[0]
            Xb = np.column_stack([b_.mp_bps, xc(b_)])
            yb = b_[col].to_numpy()
            f["joint(mp,ofi)"] = {"beta_train": beta.tolist(), "r2_test": float(1 - ((yb - Xb @ beta) ** 2).sum() / (yb**2).sum())}
            for tgt in ("co", "kr"):
                c2 = f"y_{tgt}_{h}"
                a2, b2 = tr.dropna(subset=[c2]), te.dropna(subset=[c2])
                beta2 = ols0(xc(a2), a2[c2].to_numpy())
                f[f"ofi_norm_clip->{tgt}"] = {"beta_train": beta2, "r2_test": r2(xc(b2), b2[c2].to_numpy(), beta2)}
            R["fit"][h] = f
        for h in HORIZONS:
            dd = G.dropna(subset=[f"y_bn_{h}"])
            blocks = [dd.iloc[i * len(dd) // 4:(i + 1) * len(dd) // 4] for i in range(4)]
            R[f"beta_blocks_{h}"] = [ols0(xc(k), k[f"y_bn_{h}"].to_numpy()) for k in blocks]
        t5 = te.dropna(subset=["y_bn_5s"])
        q = pd.qcut(t5.ofi_norm, 10, duplicates="drop")
        R["decile_test_5s"] = t5.groupby(q, observed=True).agg(x=("ofi_norm", "mean"), y=("y_bn_5s", "mean")).round(4).to_dict("list")
        res[s] = R
    (Path(__file__).parent / "results.json").write_text(json.dumps(res, indent=1))


if __name__ == "__main__":
    main()
