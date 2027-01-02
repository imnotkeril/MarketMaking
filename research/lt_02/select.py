"""LT-02: rank MEXC spot long-tail pairs by the pre-registered rule (SELECTION_RULE.md).

Read-only: one SELECT on the screener tables (through `docker exec ... psql`, no password on the command line) and
one public GET of MEXC exchangeInfo (market data). Writes out/ranking.{csv,md} and exchange_info.json (trimmed to
the top 15).

    python research/lt_02/select.py [--exinfo path.json] [--container marketmaking-timescaledb-1]
"""
from __future__ import annotations

import argparse
import csv
import io
import json
import math
import subprocess
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "out"
FROM, TO = "2026-12-06 00:00+00", "2026-12-22 00:00+00"
EXINFO_URL = "https://api.mexc.com/api/v3/exchangeInfo"
PEGS = {"USDC", "FDUSD", "TUSD", "USDE", "USD1", "DAI", "PYUSD", "EUR", "EURC", "XAUT", "PAXG"}
MAJORS = {"BTC", "ETH"}
LEVERAGED = ("3L", "3S", "5L", "5S", "UP", "DOWN")
PICKS, RESERVES = 10, 5
# Amendment A1 (after the first ranking, see REPORT.md "Deviations"): the registered rule did not foresee tokenized
# equities / commodities (24/7 books on an asset whose price discovery happens on a closed exchange) nor MEXC's
# "Assessment" zone (pairs under delisting review). Excluded by exchangeInfo `conceptPlates`.
A1_PLATES = {"Tokenized Stocks", "Stablecoins", "Precious Metals", "Crude Oil", "Assessment"}
# Ondo / xStock tokens the venue left untagged (fullName, or by hand: same Ondo ticker scheme and the identical
# ~340 prints/h pattern of the tagged ones), and wrapped majors (a peg of BTC / ETH, not an alt).
A1_NAMES = ("(Ondo)", "xStock")
A1_BASES = {"BILON", "TTWOON", "WBTC", "WETH", "STETH", "WSTETH", "CBBTC", "BTCB"}

SQL = f"""
SELECT s.symbol,
       count(*)                                             AS w,
       count(DISTINCT s.ts::date)                           AS d,
       sum(s.window_s)                                      AS secs,
       percentile_cont(0.5) WITHIN GROUP (ORDER BY s.spread_med_bps) AS spread,
       percentile_cont(0.5) WITHIN GROUP (ORDER BY s.tick_bps)       AS tick,
       percentile_cont(0.5) WITHIN GROUP (ORDER BY s.depth50_usd)    AS depth50,
       percentile_cont(0.5) WITHIN GROUP (ORDER BY s.vol_1h_bps)     AS vol1h,
       sum(s.n_trades)                                      AS trades,
       sum(s.volume_usd)                                    AS volume,
       sum(s.n_fills)                                       AS fills,
       sum(s.rs30_sum)                                      AS rs30_sum,
       sum(s.w30)                                           AS w30,
       max(c.vol_24h_usd)                                   AS vol24
FROM scr_samples s
LEFT JOIN scr_coins c ON c.venue = s.venue AND c.symbol = s.symbol
WHERE s.venue = 'mexc' AND s.symbol LIKE '%/USDT' AND NOT s.trades_lost
  AND s.ts >= '{FROM}' AND s.ts < '{TO}'
GROUP BY s.symbol
"""


def query(container: str) -> list[dict]:
    cmd = ["docker", "exec", container, "psql", "-U", "mm_bot", "-d", "mm_bot", "--csv",
           "-v", "ON_ERROR_STOP=1", "-c", "SET default_transaction_read_only = on;", "-c", SQL]
    out = subprocess.run(cmd, check=True, capture_output=True, text=True).stdout
    body = out[out.index("symbol,"):]  # skip the SET echo
    return list(csv.DictReader(io.StringIO(body)))


def fnum(v: str | None) -> float | None:
    return None if v in (None, "") else float(v)


def load_exinfo(path: str | None) -> dict[str, dict]:
    if path:
        data = json.loads(Path(path).read_text())
    else:
        with urllib.request.urlopen(EXINFO_URL, timeout=30) as r:  # public market data, no key
            data = json.load(r)
    return {s["symbol"]: s for s in data["symbols"]}


def venue_ok(ex: dict | None) -> str | None:
    """None when filter 7 holds, else the reason."""
    if ex is None:
        return "not in exchangeInfo"
    if ex.get("status") != "1" or not ex.get("isSpotTradingAllowed"):
        return f"status {ex.get('status')}"
    if ex.get("st"):
        return "ST flag"
    if float(ex.get("makerCommission", "1")) != 0.0:
        return f"maker {ex.get('makerCommission')}"
    if "LIMIT_MAKER" not in ex.get("orderTypes", []):
        return "no LIMIT_MAKER"
    return None


def evaluate(r: dict, ex: dict | None, amend: bool = True) -> dict:
    base = r["symbol"].split("/")[0]
    secs = float(r["secs"])
    spread, tick, vol1h = fnum(r["spread"]), fnum(r["tick"]), fnum(r["vol1h"])
    w30 = float(r["w30"])
    row = {
        "symbol": r["symbol"], "native": base + "USDT", "W": int(r["w"]), "D": int(r["d"]), "S": secs,
        "spread": spread, "tick": tick, "depth50": fnum(r["depth50"]),
        "sigma10": vol1h / math.sqrt(360) if vol1h is not None else None,
        "trades_h": float(r["trades"]) / secs * 3600 if secs > 0 else 0.0,
        "vol_day": float(r["volume"]) / secs * 86400 if secs > 0 else 0.0,
        "vol24": fnum(r["vol24"]), "fills": int(r["fills"]),
        "rs30": float(r["rs30_sum"]) / w30 if w30 > 0 else None,
    }
    row["R"] = row["spread"] / row["sigma10"] if row["spread"] and row["sigma10"] else None
    fails = []
    if row["W"] < 4 or row["D"] < 3 or secs < 2400:
        fails.append("1 coverage")
    if not (50e3 <= row["vol_day"] <= 5e6) or row["vol24"] is None or not (50e3 <= row["vol24"] <= 5e6):
        fails.append("2 volume")
    row["trades_ok_relaxed"] = row["trades_h"] >= 30
    if row["trades_h"] < 60:
        fails.append("3 trades")
    if spread is None or not (10 <= spread <= 200):
        fails.append("4 spread")
    if spread is None or tick is None or tick > spread / 2:
        fails.append("5 tick")
    if row["depth50"] is None or row["depth50"] < 1000:
        fails.append("6 depth")
    reason = venue_ok(ex)
    if reason:
        fails.append(f"7 {reason}")
    if base in MAJORS or base in PEGS or base.endswith(LEVERAGED):
        fails.append("8 major/peg/leveraged")
    plates = A1_PLATES.intersection((ex or {}).get("conceptPlates") or [])
    name = (ex or {}).get("fullName") or ""
    if amend and (plates or base in A1_BASES or any(n in name for n in A1_NAMES)):
        fails.append("A1 " + ("/".join(sorted(plates)) or name or base))
    if row["fills"] >= 30 and (row["rs30"] is None or row["rs30"] < 0):
        fails.append("9 toxic")
    if row["R"] is None:
        fails.append("no score")
    row["fails"] = fails
    return row


def rank(rows: list[dict], relax_trades: bool) -> list[dict]:
    def ok(r: dict) -> bool:
        f = [x for x in r["fails"] if not (relax_trades and x == "3 trades" and r["trades_ok_relaxed"])]
        return not f
    passed = [r for r in rows if ok(r)]
    passed.sort(key=lambda r: (-r["R"], -r["trades_h"]))
    return passed


def fmt(v, nd=1):
    return "" if v is None else (f"{v:,.{nd}f}" if isinstance(v, float) else str(v))


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--exinfo", help="saved exchangeInfo json (default: fetch the public endpoint)")
    ap.add_argument("--container", default="marketmaking-timescaledb-1")
    ap.add_argument("--as-registered", action="store_true", help="rank without amendment A1 (writes out/ranking_registered.*)")
    a = ap.parse_args()
    OUT.mkdir(exist_ok=True)
    ex = load_exinfo(a.exinfo)
    amend = not a.as_registered
    rows = [evaluate(r, ex.get(r["symbol"].replace("/", "")), amend) for r in query(a.container)]
    ranked = rank(rows, relax_trades=False)
    relaxed = len(ranked) < 8
    if relaxed:
        ranked = rank(rows, relax_trades=True)
    top = ranked[:PICKS + RESERVES]

    cols = ["symbol", "R", "spread", "sigma10", "tick", "trades_h", "vol_day", "vol24", "depth50", "fills", "rs30", "W", "D"]
    stem = "ranking" if amend else "ranking_registered"
    with open(OUT / f"{stem}.csv", "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(cols + ["fails"])
        for r in sorted(rows, key=lambda r: -(r["R"] or -1e9)):
            w.writerow([r[c] for c in cols] + [";".join(r["fails"])])
    lines = [f"amendment A1: {amend}; universe {len(rows)} coins; passed filters 1-9: {len(ranked)}; trades filter relaxed: {relaxed}", "",
             "| # | pair | R | spread bps | sigma10 bps | tick bps | trades/h | vol/day $ | vol24 $ | depth50 $ | fills | rs30 bps | W | D |",
             "|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"]
    for i, r in enumerate(top, 1):
        lines.append(f"| {i} | {r['symbol']} | {fmt(r['R'], 2)} | {fmt(r['spread'])} | {fmt(r['sigma10'])} | {fmt(r['tick'], 2)} | "
                     f"{fmt(r['trades_h'], 0)} | {fmt(r['vol_day'], 0)} | {fmt(r['vol24'], 0)} | {fmt(r['depth50'], 0)} | "
                     f"{r['fills']} | {fmt(r['rs30'])} | {r['W']} | {r['D']} |")
    from collections import Counter
    c = Counter(f.split(" ")[0] for r in rows for f in r["fails"])
    lines += ["", "first-failing counts per filter (a coin can fail several): " + ", ".join(f"{k}: {v}" for k, v in sorted(c.items()))]
    (OUT / f"{stem}.md").write_text("\n".join(lines) + "\n")
    keep = {r["native"]: ex[r["native"]] for r in top}
    for m in ("BTCUSDT", "ETHUSDT"):
        keep[m] = ex[m]
    if amend:
        (HERE / "exchange_info.json").write_text(json.dumps(keep, indent=1, sort_keys=True) + "\n")
    print("\n".join(lines))


if __name__ == "__main__":
    main()
