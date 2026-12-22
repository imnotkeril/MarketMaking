"""LEAD-01 step 3: instance files per cell (venue x pair x variant) -> out/<cell>/instance.yaml. Prints the cell names.

mexc: research/venue_v01/mmpro-mexc-<pair>.yaml as MM-X01 ran it ($10k, touch off, loss limits out of reach).
bin:  config/strategies/mm-<pair>.yaml with the BIG-04 toxkeep set as ab.sh builds it (loss limits out of reach,
      open-order caps raised), strategy mm_pro.
Lead variants append the Binance USD-M perp of the pair as the last instrument (the leader, never quoted).
"""
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = HERE / "out"
TOX = {"eth": "40000", "btc": "100000"}


def variants():
    for line in (HERE / "variants.txt").read_text().splitlines():
        if line.strip() and not line.startswith("#"):
            name, params = line.split("|", 1)
            yield name, [p.strip() for p in params.split(",") if p.strip()]


def mexc(pair):
    s = (ROOT / f"research/venue_v01/mmpro-mexc-{pair}.yaml").read_text()
    s = re.sub(r"(?m)^( *(daily_loss_pct|max_drawdown_pct)): .*", r'\1: "0.99"', s)
    s = re.sub(r"(?m)^( *touch): true", r"\1: false", s)
    return s


def binance(pair):
    s = (ROOT / f"config/strategies/mm-{pair}.yaml").read_text()
    s = re.sub(r"(?m)^( *(daily_loss_pct|max_drawdown_pct)): .*", r'\1: "0.99"', s)
    s = re.sub(r"(?m)^strategy: .*", "strategy: mm_pro", s)
    s = re.sub(r"(?m)^( *max_open_orders): .*", r"\1: 40", s)
    s = re.sub(r"(?m)^( *max_venue_orders): .*", r"\1: 20", s)
    assert "params:" not in s
    return s + "params:\n" + "".join(f"  {p}\n" for p in [
        "tox_pull: true", "tox_window_ms: 2000", f'tox_flow_usd: "{TOX[pair]}"', "tox_hold_ms: 3000", "keep_queue: true"])


def with_lead(s, pair, params):
    perp = f"binance_usdm:{pair.upper()}USDT:perp"
    s = re.sub(r'(?m)^(instruments: \[.*)\]', lambda m: f'{m.group(1)}, "{perp}"]', s)
    s = re.sub(r"(?m)^(fee_tier: \{.*) \}", r"\1, binance_usdm: retail }", s)
    s = re.sub(r"(?m)^latency:\n", "latency:\n  binance_usdm: { order_ms: 0, cancel_ms: 0, market_data_ms: 0 }\n", s)
    assert perp in s and "binance_usdm: retail" in s and "binance_usdm: { order" in s
    lines = "".join(f"  {p}\n" for p in params)
    return re.sub(r"(?m)^params:\n", "params:\n" + lines, s, count=1)


def main():
    cells = []
    for venue, make in (("mexc", mexc), ("bin", binance)):
        for pair in ("btc", "eth"):
            for name, params in variants():
                s = make(pair)
                if params:
                    s = with_lead(s, pair, params)
                cell = f"{venue}_{pair}_{name}"
                s = re.sub(r"(?m)^id: .*", f"id: lead01-{cell.replace('_', '-')}", s)
                (OUT / cell).mkdir(parents=True, exist_ok=True)
                (OUT / cell / "instance.yaml").write_text(s)
                cells.append(cell)
    print("\n".join(cells) if len(sys.argv) < 2 else "")


if __name__ == "__main__":
    main()
