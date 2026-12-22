"""Fee schedules of `config/fees/*.yaml` (one file per venue product line, the bot's own source of truth).

Rates are bps of notional, written as strings so they stay exact (`Decimal`); a negative maker rate is a rebate. A rate is a
plain string or a map `{group: rate, default: rate}`; the groups are symbol lists under `groups:` (Bybit's group1 = BTC, ETH,
SOL, XRP). `what_if: true` marks tiers a paper account cannot reach (market-maker programs).

    maker_bps("binance_usdm", "vip3")                      -> 1.2
    maker_bps("bybit_linear", "mm3", symbol="ETHUSDT")     -> -0.5     (group1)
    tier("kraken_spot", "t3").requirement                  -> '>= $10K 30d or $20K assets'
"""
from __future__ import annotations

from dataclasses import dataclass, field
from functools import lru_cache
from decimal import Decimal
from pathlib import Path
from typing import Any

FEES_DIR = Path(__file__).resolve().parents[2] / "config" / "fees"

Rate = Decimal | dict[str, Decimal]


@dataclass(frozen=True)
class Tier:
    """One fee tier of a venue schedule."""

    id: str
    maker: Rate
    taker: Rate
    requirement: str = ""
    what_if: bool = False


@dataclass(frozen=True)
class Schedule:
    """The fee file of one venue product line."""

    venue: str
    checked: str
    source: str
    tiers: dict[str, Tier]
    groups: dict[str, list[str]] = field(default_factory=dict)

    def group_of(self, symbol: str) -> str:
        """The rate group of `symbol` ('BTCUSDT', 'BTC/USDT' and 'btc-usdt' are the same); 'default' when it is in none."""
        want = _norm(symbol)
        for name, members in self.groups.items():
            if want in {_norm(m) for m in members}:
                return name
        return "default"


def _norm(symbol: str) -> str:
    return symbol.replace("/", "").replace("-", "").replace("_", "").upper()


def _rate(v: Any) -> Rate:
    if isinstance(v, dict):
        return {str(k): Decimal(str(x)) for k, x in v.items()}
    return Decimal(str(v))


def parse_schedule(doc: dict[str, Any]) -> Schedule:
    """Build a `Schedule` from a parsed fee yaml document; every file needs a `retail` tier."""
    tiers = {}
    for t in doc["tiers"]:
        tiers[t["id"]] = Tier(id=t["id"], maker=_rate(t["maker_bps"]), taker=_rate(t["taker_bps"]),
                              requirement=str(t.get("requirement", "")), what_if=bool(t.get("what_if", False)))
    if "retail" not in tiers:
        raise ValueError(f"fee schedule {doc.get('venue')!r} has no retail tier")
    return Schedule(venue=doc["venue"], checked=str(doc.get("checked", "")), source=str(doc.get("source", "")), tiers=tiers,
                    groups={k: list(v) for k, v in (doc.get("groups") or {}).items()})


@lru_cache(maxsize=None)
def _read(path: str) -> Schedule:
    import yaml  # noqa: PLC0415 - only needed when a schedule is read

    return parse_schedule(yaml.safe_load(Path(path).read_text(encoding="utf-8")))


def load_schedule(venue: str, fees_dir: Path | None = None) -> Schedule:
    """Read `<fees_dir>/<venue>.yaml` (default `config/fees`); a file is parsed once per process."""
    return _read(str(Path(fees_dir or FEES_DIR) / f"{venue}.yaml"))


def load_all(fees_dir: Path | None = None) -> dict[str, Schedule]:
    """Every schedule of the directory, keyed by venue."""
    d = Path(fees_dir or FEES_DIR)
    return {p.stem: load_schedule(p.stem, d) for p in sorted(d.glob("*.yaml"))}


def tier(venue: str, tier_id: str, fees_dir: Path | None = None) -> Tier:
    """The named tier of a venue; KeyError names the venue and the known tiers."""
    s = load_schedule(venue, fees_dir)
    try:
        return s.tiers[tier_id]
    except KeyError:
        raise KeyError(f"{venue}: no tier {tier_id!r} (have {', '.join(s.tiers)})") from None


def rate_bps(venue: str, tier_id: str, role: str = "maker", symbol: str | None = None, fees_dir: Path | None = None) -> float:
    """Fee in bps of notional for `role` ('maker' | 'taker'); `symbol` picks the group of a grouped rate."""
    if role not in ("maker", "taker"):
        raise ValueError(f"role must be maker or taker, got {role!r}")
    s = load_schedule(venue, fees_dir)
    t = s.tiers[tier_id] if tier_id in s.tiers else tier(venue, tier_id, fees_dir)
    r = t.maker if role == "maker" else t.taker
    if isinstance(r, dict):
        r = r[s.group_of(symbol)] if symbol is not None and s.group_of(symbol) in r else r["default"]
    return float(r)


def maker_bps(venue: str, tier_id: str, symbol: str | None = None, fees_dir: Path | None = None) -> float:
    """Maker fee of a tier in bps (negative = rebate)."""
    return rate_bps(venue, tier_id, "maker", symbol, fees_dir)


def taker_bps(venue: str, tier_id: str, symbol: str | None = None, fees_dir: Path | None = None) -> float:
    """Taker fee of a tier in bps."""
    return rate_bps(venue, tier_id, "taker", symbol, fees_dir)


def fee_usd(notional: float, bps_rate: float) -> float:
    """Fee in USD of `notional` at `bps_rate` (negative = rebate)."""
    return notional * bps_rate / 1e4
