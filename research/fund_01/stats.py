"""FUND-01 statistics: annualised mean with Newey-West SE, max drawdown, pooled portfolio (PREREG "Statistics")."""
import numpy as np
import pandas as pd

LAG = 30


def nw_se_mean(x, lag=LAG):
    """Newey-West (Bartlett) standard error of the mean of x."""
    x = np.asarray(x, float)
    x = x[~np.isnan(x)]
    n = len(x)
    if n < 2:
        return float("nan")
    e = x - x.mean()
    v = e @ e / n
    for k in range(1, min(lag, n - 1) + 1):
        v += 2 * (1 - k / (lag + 1)) * (e[k:] @ e[:-k]) / n
    return float(np.sqrt(max(v, 0.0) / n))


def max_drawdown(daily_pnl):
    """Largest peak-to-trough fall of the cumulative (non-compounded) PnL, as a positive fraction of capital."""
    c = np.concatenate([[0.0], np.cumsum(np.asarray(daily_pnl, float))])
    return float(np.max(np.maximum.accumulate(c) - c))


def summarise(daily_pnl):
    x = np.asarray(daily_pnl, float)
    ann = x.mean() * 365
    se = nw_se_mean(x) * 365
    return {"days": len(x), "ann": ann, "se": se, "t": ann / se if se > 0 else float("nan"),
            "mdd": max_drawdown(x)}


def pooled(series_by_pair):
    """Equal-weight average of the pairs live each day -> one daily series."""
    df = pd.DataFrame(series_by_pair)
    return df.mean(axis=1, skipna=True).dropna()
