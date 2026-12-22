"""Helpers of the study regression tests: load a script by path, compare outputs with the pre-CODE-03 goldens."""
from __future__ import annotations

import importlib.util
import json
import math
import shutil
from pathlib import Path

RESEARCH = Path(__file__).resolve().parents[2]
FIX = Path(__file__).resolve().parent / "fixtures"


def load_script(name: str, rel: str):
    """Import `research/<rel>` as a module called `name` (the study dirs are not packages)."""
    spec = importlib.util.spec_from_file_location(name, RESEARCH / rel)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def stage(study: str, dest: Path) -> Path:
    """Copy `fixtures/studies/<study>` to `dest` (the scripts write next to their `out/`)."""
    shutil.copytree(FIX / "studies" / study, dest)
    return dest


def norm(text: str) -> str:
    return text.replace("\r\n", "\n")


def golden(rel: str) -> str:
    return norm((FIX / "golden" / rel).read_text(encoding="utf-8"))


def read(p: Path) -> str:
    return norm(Path(p).read_text(encoding="utf-8"))


def close(a, b, path="$", rel=1e-9, atol=1e-12):
    """Recursive equality of parsed json: floats to `rel` or `atol` (tails of the normal cdf differ in the last digits), NaN == NaN."""
    if isinstance(a, dict):
        assert isinstance(b, dict) and a.keys() == b.keys(), path
        for k in a:
            close(a[k], b[k], f"{path}.{k}", rel, atol)
    elif isinstance(a, list):
        assert isinstance(b, list) and len(a) == len(b), path
        for i, (x, y) in enumerate(zip(a, b)):
            close(x, y, f"{path}[{i}]", rel, atol)
    elif isinstance(a, float) or isinstance(b, float):
        if isinstance(a, float) and math.isnan(a):
            assert isinstance(b, float) and math.isnan(b), path
        else:
            assert a == b or abs(a - b) <= max(rel * max(abs(a), abs(b)), atol), (path, a, b)
    else:
        assert a == b, (path, a, b)


def json_close(text_a: str, text_b: str, rel=1e-9):
    close(json.loads(text_a), json.loads(text_b), rel=rel)
