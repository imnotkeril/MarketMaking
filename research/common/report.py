"""Markdown tables and result files in the layout the studies' REPORT tables use.

    md_table(["a", "b"], [["1", "2"]], "lr")  ->  ['| a | b |', '|---|---:|', '| 1 | 2 |']

An empty cell prints as `| |` (a single space), as the hand-built rows of the studies did.
"""
from __future__ import annotations

import json
from collections.abc import Iterable, Sequence
from pathlib import Path
from typing import Any


def md_row(cells: Iterable[object]) -> str:
    """One table row; every cell is `str()`-ed, an empty cell keeps a single space between its pipes."""
    out = "|"
    for c in cells:
        s = str(c)
        out += (f" {s} |" if s else " |")
    return out


def md_sep(align: str | Sequence[str]) -> str:
    """Separator row from an alignment string of 'l' (left) and 'r' (right) per column."""
    return "|" + "|".join("---:" if a == "r" else "---" for a in align) + "|"


def md_head(header: Sequence[str], align: str | Sequence[str] | None = None) -> list[str]:
    """Header row and separator; `align` defaults to all-left."""
    return [md_row(header), md_sep(align if align is not None else "l" * len(header))]


def md_table(header: Sequence[str], rows: Iterable[Iterable[object]], align: str | Sequence[str] | None = None) -> list[str]:
    """Header, separator and rows as a list of lines."""
    return md_head(header, align) + [md_row(r) for r in rows]


def write_text(path: Path, text: str) -> None:
    """Write `text` + newline (UTF-8, LF), creating the parent directory."""
    p = Path(path)
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(text + "\n", encoding="utf-8", newline="\n")


def write_lines(path: Path, lines: Iterable[str]) -> str:
    """Write lines joined by newline (+ final newline); returns the text without the final newline."""
    text = "\n".join(lines)
    write_text(path, text)
    return text


def write_json(path: Path, obj: Any, indent: int | None = 1, **kw: Any) -> None:
    """json.dump with the studies' defaults (indent 1, no trailing newline, LF)."""
    p = Path(path)
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(json.dumps(obj, indent=indent, **kw), encoding="utf-8", newline="\n")
