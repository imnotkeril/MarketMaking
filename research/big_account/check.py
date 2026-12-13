"""Independent check of a scenario table (BIG-02): every fee again from fills.csv, in Python.

    python research/big_account/check.py research/big_account/out/probe_bybit_linear [...]

Prints one maker and one taker fill per tier with the arithmetic, the loss before fees per cell, and exits 1 on any
difference. Instruments with a contract size other than 1 are listed in CONTRACT.
"""
import csv
import json
import sys
from decimal import Decimal as D
from pathlib import Path

CONTRACT = {"okx_swap:BTC-USDT-SWAP:perp": D("0.01")}
EPS = D("1e-9")


def main(dirs: list[str]) -> int:
    bad = 0
    for out in map(Path, dirs):
        shown = set()
        for cell in json.loads((out / "scenarios.json").read_text()):
            s = cell["summary"]
            if s is None:
                continue
            venues = {v["venue"]: v for v in cell["venues"]}
            fees, volume = D(0), dict.fromkeys(venues, D(0))
            with open(out / f'{D(cell["deposit"]):f}-{cell["slot"]}' / "fills.csv", newline="") as f:
                for row in csv.DictReader(f):
                    v = venues[row["instrument"].split(":")[0]]
                    bps = D(v[row["role"] + "_bps"])
                    notional = D(row["price"]) * D(row["qty"]) * CONTRACT.get(row["instrument"], D(1))
                    fee = notional * bps / 10000
                    bad += abs(fee - D(row["fee"])) > EPS
                    fees += fee
                    volume[v["venue"]] += notional
                    key = (v["venue"], v["tier"], row["role"])
                    if key not in shown:
                        shown.add(key)
                        print(f'{" ".join(key)}: {notional:.4f} USD x {bps} bps = {fee:.6f} | engine {D(row["fee"]):.6f}')
            total = sum(volume.values())
            ok = abs(fees - D(s["fees"])) < EPS and all(abs(volume[k] - D(v["notional"])) < EPS for k, v in venues.items())
            bad += not ok
            before_fees = (D(s["equity"]) - D(s["deposit"]) + D(s["fees"])) / total * 10000 if total else D(0)
            print(f'  {cell["deposit"]:>8} {cell["slot"]:6} fees {fees:.2f} {"ok" if ok else "DIFFERENT"}, before fees {before_fees:.3f} bps')
    print("differences:", bad)
    return int(bad > 0)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
