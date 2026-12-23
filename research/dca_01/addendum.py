"""DCA-01 correction made after the frozen run (REPORT "Bug found after the run"); the frozen files are not touched.

  python -m dca_01.addendum     # needs LAB_DATA_DSN; -> results/sensitivity_starting_capital_fixed.csv

`run.sensitivities` passed lump=100, which `engine.simulate` adds in USDT: 100 USDT of starting capital instead of the
registered 100 monthly contributions. This repeats that one sensitivity with 100 x 1,000 USDT.
"""
import pandas as pd

from dca_01 import engine as E
from dca_01 import run as R

LUMP = 100 * E.MONTHLY


def starting_capital(mkt, days, periods, k, months=24):
    ind, rows = R.both_units(mkt.close, k), []
    for period, (first, last) in periods.items():
        acc = R.accounts(mkt, days, first, last, months)
        plain, flat = (E.simulate(mkt, acc, s, lump=LUMP) for s in (E.Plain(), E.ConstantCash(0.30)))
        for variant in [v for v in R.MAIN if v[0] == "P"]:
            r = E.simulate(mkt, acc, R.strategy(variant, ind), lump=LUMP)
            assert (r.contributed == LUMP + r.months * E.MONTHLY).all()
            rows.append({"period": period, "case": "starting capital 100 contributions (fixed)", "variant": R.label(variant),
                         "accounts": len(acc), "G": ((r.value - plain.value) / r.contributed).mean(),
                         "G_30pct_cash_never_spent": ((flat.value - plain.value) / r.contributed).mean(),
                         "cash_share": r.cash_share.mean(), "ledger_error": r.ledger_error})
    return pd.DataFrame(rows)


if __name__ == "__main__":
    _, mkt_, days_, syms_ = R.state()
    df = starting_capital(mkt_, days_, R.PERIODS, len(syms_))
    df.to_csv(R.RESULTS / "sensitivity_starting_capital_fixed.csv", index=False, float_format="%.6g", lineterminator="\n")
    print(df.to_string())
