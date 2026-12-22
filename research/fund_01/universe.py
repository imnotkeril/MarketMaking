"""FUND-01 alt selection on dev data only (PREREG "Universe").

Candidates: Binance USD-M USDT perpetuals onboarded before 2021-01-01, trading today, with a trading Binance spot
<base>USDT pair, base not BTC/ETH/SOL or a stablecoin. Filter: median daily perp quote volume over dev >= $100M.
Rank: mean settled funding rate over dev. Top 5.
"""
import pandas as pd

from fund_01 import data as D

MAJORS = ("BTC", "ETH", "SOL")
STABLE = {"USDC", "BUSD", "TUSD", "USDP", "FDUSD", "DAI", "USDE", "EUR", "PAX", "UST"}
DEV = (pd.Timestamp("2021-01-01", tz="UTC"), pd.Timestamp("2024-01-01", tz="UTC"))
MIN_QVOL = 100e6
N_ALTS = 5


def candidates(univ):
    ok = (univ["onboard"] < DEV[0]) & univ["spot"] & ~univ["coin"].isin(MAJORS) & ~univ["coin"].isin(STABLE)
    return sorted(univ.loc[ok, "coin"])


def rank(stats, n=N_ALTS, min_qvol=MIN_QVOL):
    """stats: DataFrame[coin, mean_rate, med_qvol] -> top-n coins by mean_rate among med_qvol >= min_qvol."""
    s = stats[stats["med_qvol"] >= min_qvol].sort_values(["mean_rate", "coin"], ascending=[False, True])
    return list(s["coin"].head(n))


def dev_stats(coins):
    rows = []
    for c in coins:
        f = D.funding("binance", c, DEV[0])
        f = f[(f["ts"] >= DEV[0]) & (f["ts"] < DEV[1])]
        k = D.candles("binance", "perp", c, DEV[0], interval="1d")
        k = k[(k.index >= DEV[0]) & (k.index < DEV[1])]
        if len(f) < 100 or len(k) < 100:
            continue
        rows.append({"coin": c, "mean_rate": f["rate"].mean(), "prints": len(f), "med_qvol": k["qvol"].median()})
    return pd.DataFrame(rows)


def select():
    stats = dev_stats(candidates(D.binance_universe()))
    D.OUT.mkdir(exist_ok=True)
    stats.sort_values("mean_rate", ascending=False).to_csv(D.OUT / "universe_dev.csv", index=False, float_format="%.6g")
    return rank(stats)


if __name__ == "__main__":
    print(select())
