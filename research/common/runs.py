"""Finished replay runs on disk: a window directory holds `done`, `summary.json` and optional csv / txt side files.

`summary.json` carries decimal strings (`equity`, `deposit`, `fees`, `notional`) and integer counts. Every study
reads the same few fields; this module reads them once and derives net / gross / bps the same way.
"""
from __future__ import annotations

import csv
import json
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from common.metrics import NAN, bps


@dataclass(frozen=True)
class RunSummary:
    """The headline fields of one replay window (`summary.json`)."""

    equity: float
    deposit: float
    fees: float
    notional: float
    fills: int
    raw: dict[str, Any]

    @property
    def net(self) -> float:
        """Equity change over the run, open position marked, after fees."""
        return self.equity - self.deposit

    @property
    def gross(self) -> float:
        """Net plus the fees paid (the result before fees)."""
        return self.net + self.fees

    @property
    def gross_bps(self) -> float:
        return bps(self.gross, self.notional)

    @property
    def net_bps(self) -> float:
        return bps(self.net, self.notional)

    def markout_bps(self, horizon: str | float) -> float:
        """Notional-weighted markout (bps, + = good) at `horizon` seconds from `stats.markouts`; NaN when absent."""
        key = f"{horizon:g}" if isinstance(horizon, float) else str(horizon)
        m = ((self.raw.get("stats") or {}).get("markouts") or {}).get(key, {})
        return float(m.get("bps", NAN))


def read_summary(window: Path) -> RunSummary:
    """Parse `<window>/summary.json`."""
    s = json.loads((Path(window) / "summary.json").read_text())
    return RunSummary(equity=float(s["equity"]), deposit=float(s["deposit"]), fees=float(s["fees"]),
                      notional=float(s["notional"]), fills=int(s["fills"]), raw=s)


def done_windows(cell: Path) -> list[Path]:
    """Window directories of `cell` that finished (have a `done` marker), sorted by name; [] when `cell` does not exist."""
    cell = Path(cell)
    if not cell.is_dir():
        return []
    return sorted(p for p in cell.iterdir() if p.is_dir() and (p / "done").exists())


def read_text_if_exists(path: Path) -> str:
    """Stripped text of `path`, '' when the file is missing (counters.txt and the like)."""
    path = Path(path)
    return path.read_text().strip() if path.exists() else ""


def read_csv_rows(path: Path) -> Iterator[dict[str, str]]:
    """Rows of a csv file as dicts of strings."""
    with open(path, newline="") as f:
        yield from csv.DictReader(f)
