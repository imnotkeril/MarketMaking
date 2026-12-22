"""Generates the small committed fixtures of the CODE-03 regression tests (deterministic, no database).

    python research/common/tests/fixtures/gen_fixtures.py     # rewrites fixtures/studies/<study>/{out,windows.txt,...}

Each study gets a miniature of the git-ignored `out/` tree its aggregation script reads: replay window directories with
`done`, `summary.json` (and `fills.csv`, `equity.csv`, `markouts.csv`, `counters.txt` where the script reads them). The
numbers are synthetic; the tests pin what the aggregation scripts compute from them (golden/), before and after the
scripts were moved onto `research/common`.
"""
import csv
import json
import random
from datetime import datetime, timedelta, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent / "studies"


def window(d: Path, rnd: random.Random, deposit: int, *, drift=0.0, notional=None, fills=None, markouts=("5",), maker=True,
           sd=3.0):
    """One replay window dir: summary.json in the shape of `replay` (decimal strings), plus `done`."""
    d.mkdir(parents=True, exist_ok=True)
    notional = notional if notional is not None else rnd.uniform(0.5, 2.0) * deposit * 20
    fee_bps = rnd.uniform(0.0, 3.0)
    fees = notional * fee_bps / 1e4
    gross_bps = drift + rnd.gauss(0, sd)
    net = notional * gross_bps / 1e4 - fees
    n = fills if fills is not None else int(rnd.uniform(40, 400))
    s = {"deposit": f"{deposit}", "equity": f"{deposit + net:.6f}", "fees": f"{fees:.6f}", "notional": f"{notional:.4f}",
         "fills": n, "maker_fills": n if maker else n // 2, "refused": {"warmup": 3, "cap": rnd.randint(0, 5)},
         "digest": f"{rnd.getrandbits(32):08x}",
         "stats": {"markouts": {h: {"bps": f"{rnd.gauss(0.3, 1.0):.4f}", "n": n} for h in markouts}}}
    (d / "summary.json").write_text(json.dumps(s, indent=1))
    (d / "done").write_text("")
    return s


def perps_mm():
    rnd = random.Random(11)
    out = ROOT / "perps_mm" / "out" / "main"
    for v, sym, dep in (("binance_usdm", "eth", 10000), ("binance_usdm", "btc", 50000), ("bybit_linear", "eth", 10000),
                        ("okx_swap", "btc", 10000)):
        cell = out / f"{v}_{sym}_{dep}_on"
        for w in "abcdef":
            window(cell / w, rnd, dep, drift=0.9)
        for w in ("H1", "H2", "H3"):
            window(cell / w, rnd, dep, drift=0.4)


def big_account():
    rnd = random.Random(12)
    base = ROOT / "big_account" / "out"
    for v, imp in (("binance", "full"), ("coinbase", "on"), ("kraken", "on")):
        for dep in (10000, 50000):
            for p in ("btc", "eth"):
                for w in ("d1", "d2", "d3", "d4", "d5"):
                    window(base / "capacity" / f"{v}_{p}_{dep}_{imp}" / w, rnd, dep, drift=6.0 if v == "binance" else 2.0)
                for w in ("h14a", "h14b"):
                    window(base / "capacity_holdout" / f"{v}_{p}_{dep}_{imp}" / w, rnd, dep, drift=5.0)
    # capacity_agg also reads the three impact modes of one venue and several sizes
    for imp in ("off", "on"):
        for dep in (10000, 50000, 250000):
            for p in ("btc",):
                for w in ("d1", "d2", "d3"):
                    window(base / "capacity2" / f"binance_{p}_{dep}_{imp}" / w, rnd, dep, drift=5.0 - dep / 30000)


def mm_pro():
    rnd = random.Random(13)
    out = ROOT / "mm_pro" / "out"
    for cfg, gain in (("mm", 0.0), ("toxkeep", 0.8)):
        for pair in ("eth", "btc"):
            for label in ("w1", "w2"):
                for warm in ("0", "1"):
                    d = out / cfg / f"{pair}_{label}_{warm}"
                    s = window(d, rnd, 10000, drift=1.0 + gain, markouts=("1", "5"))
                    notional = float(s["notional"])
                    with open(d / "markouts.csv", "w", newline="") as f:
                        w = csv.writer(f)
                        w.writerow(["horizon_s", "markout_bps", "price", "qty"])
                        for i in range(12):
                            for h in ("1", "5"):
                                w.writerow([h, "NaN" if i == 5 else f"{rnd.gauss(0.2, 1):.4f}", f"{2000 + i}.5", f"{notional / 12 / 2000:.5f}"])
                    (d / "counters.txt").write_text('counters {"quotes": %d, "pulls": %d}\n' % (rnd.randint(100, 900), rnd.randint(0, 50)))


def quoting_q01():
    rnd = random.Random(14)
    out = ROOT / "quoting_q01" / "out" / "dev"
    for cfg, gain in (("base", 0.0), ("wide", 0.6), ("skew", -0.3), ("zero", 0.2)):
        for pair in ("eth", "btc"):
            cell = out / f"{cfg}_{pair}_10000"
            for w in ("d1", "d2", "d3", "d4"):
                if cfg == "zero" and w == "d4":
                    window(cell / w, rnd, 10000, notional=0.0, fills=0)  # no fills: dropped
                    continue
                window(cell / w, rnd, 10000, drift=1.5 + gain)
                if cfg != "base" and w == "d1":
                    (cell / w / "counters.txt").write_text("counters 1\n")


def iso(t: datetime) -> str:
    return t.strftime("%Y-%m-%dT%H:%M:%SZ")


def mexc_mm():
    rnd = random.Random(15)
    root = ROOT / "mexc_mm"
    wins = [("d1", "2026-12-21T03:45:00Z", "2026-12-21T04:15:00Z"), ("d2", "2026-12-21T04:15:00Z", "2026-12-21T04:45:00Z"),
            ("d3", "2026-12-21T04:45:00Z", "2026-12-21T05:15:00Z"), ("h1", "2026-12-21T05:15:00Z", "2026-12-21T05:55:00Z"),
            ("h2", "2026-12-21T05:55:00Z", "2026-12-21T06:35:00Z")]
    (root).mkdir(parents=True, exist_ok=True)
    (root / "windows.txt").write_text("# fixture windows\n" + "\n".join(f"{a} {b} {c}" for a, b, c in wins) + "\n")
    for pair, dep in (("btc", 10000), ("eth", 10000), ("btc", 50000), ("eth", 50000)):
        for label, a, b in wins:
            d = root / "out" / f"{pair}_{dep}" / label
            s = window(d, rnd, dep, drift=0.7, markouts=("30",), maker=False)
            t0 = datetime.fromisoformat(a.replace("Z", "+00:00"))
            t1 = datetime.fromisoformat(b.replace("Z", "+00:00"))
            n_min = int((t1 - t0).total_seconds() // 60)
            eq, final = float(s["deposit"]), float(s["equity"])
            with open(d / "equity.csv", "w", newline="") as f:
                w = csv.writer(f)
                w.writerow(["ts", "equity"])
                for i in range(n_min + 1):
                    eq0 = float(s["deposit"]) + (final - float(s["deposit"])) * i / n_min + rnd.gauss(0, 0.4)
                    w.writerow([iso(t0 + timedelta(minutes=i)), f"{eq0:.4f}"])
            with open(d / "fills.csv", "w", newline="") as f:
                w = csv.writer(f)
                w.writerow(["ts", "role", "side", "price", "qty"])
                for i in range(int(s["fills"])):
                    w.writerow([iso(t0 + timedelta(seconds=i)), "maker" if rnd.random() < 0.9 else "taker", "buy", "2000.0", "0.01"])


def lead_01():
    rnd = random.Random(16)
    out = ROOT / "lead_01" / "out"
    for venue, pair in (("mexc", "btc"), ("bin", "eth")):
        for variant, gain in (("base", 0.0), ("lead2", 0.5), ("lead2s", 0.3)):
            cell = out / f"{venue}_{pair}_{variant}"
            for label in ("d1", "d2", "d3", "h1"):
                d = cell / label
                window(d, rnd, 10000, drift=1.0 + gain)
                if variant != "base":
                    (d / "counters.txt").write_text('refused {} {"lead_pulls":[%d,%d],"quotes":123}\n' % (rnd.randint(1, 30), rnd.randint(1, 30)))
    # hours.py: one run dir with equity + fills over 3 h
    t0 = datetime(2026, 12, 7, 8, 0, tzinfo=timezone.utc)
    for name, gain in (("bin_btc_base", 0.0), ("bin_btc_lead2", 0.4), ("bin_eth_base", 0.0), ("bin_eth_lead2", 0.2)):
        d = out / name / "d07b"
        d.mkdir(parents=True, exist_ok=True)
        eq = 10000.0
        with open(d / "equity.csv", "w", newline="") as f:
            w = csv.writer(f)
            w.writerow(["ts", "equity", "fees"])
            for i in range(0, 181, 10):
                eq += rnd.gauss(0.5 + gain, 1.0)
                w.writerow([iso(t0 + timedelta(minutes=i)), f"{eq:.4f}", f"{i * 0.02:.4f}"])
        with open(d / "fills.csv", "w", newline="") as f:
            w = csv.writer(f)
            w.writerow(["ts", "price", "qty"])
            for i in range(0, 180, 3):
                w.writerow([iso(t0 + timedelta(minutes=i)), "60000.0", "0.01"])


def main():
    for f in (perps_mm, big_account, mm_pro, quoting_q01, mexc_mm, lead_01):
        f()


if __name__ == "__main__":
    main()
