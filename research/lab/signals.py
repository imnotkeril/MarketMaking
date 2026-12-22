"""`python -m lab signals [--publish]`: check `lab/signals.yaml` against the code and print it as a table.

Checked: every entry has every field, name + version is unique, every `impl` path exists and defines its symbol, the
causality test (file and function) exists or is an explicit `none` with a reason, every consumer exists. Exit code 1
and one line per problem otherwise.

`--publish` upserts the `research_results` row of kind `signals` (database of `common/mmdb.py`); only a registry
without problems is published. Without the flag nothing is written.
"""
from __future__ import annotations

import argparse
import ast
import re
import sys
from collections.abc import Hashable
from pathlib import Path
from typing import Any

import yaml

REPO = Path(__file__).resolve().parents[2]
REGISTRY = Path(__file__).resolve().parent / "signals.yaml"
KIND = "signals"
UNKNOWN = "unknown"

Entry = dict[str, Any]

FIELDS = (
    "name", "version", "impl", "inputs", "sampling", "params", "output", "warmup", "known_at", "deterministic",
    "causality_test", "parity", "consumers", "evidence",
)
OPTIONAL = ("notes",)
IMPL = ("language", "path", "symbol", "stage")
INPUTS = ("stream", "depth", "venues")
SAMPLING = ("kind", "assumed_interval")
PARAM = ("name", "type", "default", "bounds")
OUTPUT = ("type", "fields", "unit", "range")
STREAMS = {"book", "prints", "bars", "fills"}
SAMPLING_KINDS = {"per_event", "bar", "timer"}
OUTPUT_TYPES = {"scalar", "vector", "events", "levels", "state"}
STAGES = {"live", "lab"}


class _UniqueKeys(yaml.SafeLoader):
    """SafeLoader that refuses a repeated key instead of keeping the last value."""

    def construct_mapping(self, node: yaml.MappingNode, deep: bool = False) -> dict[Hashable, Any]:
        seen: set[object] = set()
        for key_node, _ in node.value:
            key = self.construct_object(key_node, deep=deep)
            if key in seen:
                raise yaml.constructor.ConstructorError(None, None, f"repeated key {key!r}", key_node.start_mark)
            seen.add(key)
        return super().construct_mapping(node, deep=deep)


def load(path: Path = REGISTRY) -> list[Entry]:
    """The raw entries; ValueError when the file is not a `signals:` list of mappings."""
    try:
        data = yaml.load(path.read_text(encoding="utf-8"), Loader=_UniqueKeys)  # noqa: S506 - a SafeLoader
    except (OSError, yaml.YAMLError) as e:
        raise ValueError(f"cannot read {path.name}: {e}") from e
    entries = data.get("signals") if isinstance(data, dict) else None
    if not isinstance(entries, list) or not entries or not all(isinstance(e, dict) for e in entries):
        raise ValueError(f"{path.name}: expected a non-empty list of mappings under `signals`")
    return entries


def _python_symbols(source: str) -> set[str]:
    """Top-level names, and `Class.method`."""
    names: set[str] = set()
    for node in ast.parse(source).body:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            names.add(node.name)
        if isinstance(node, ast.ClassDef):
            names |= {f"{node.name}.{m.name}" for m in node.body if isinstance(m, (ast.FunctionDef, ast.AsyncFunctionDef))}
    return names


def _rust_defines(source: str, name: str) -> bool:
    return re.search(rf"\b(?:fn|struct|enum|trait|type|const|static)\s+{re.escape(name)}\b", source) is not None


def _rust_impl_blocks(source: str, owner: str) -> list[str]:
    """Bodies of the `impl ... Owner` blocks, found by brace depth."""
    blocks = []
    header = rf"^[ \t]*impl\b(?:\s*<[^>{{]*>)?\s+(?:[^{{;]*?\sfor\s+)?{re.escape(owner)}\b(?![^{{;]*\sfor\s)[^{{;]*\{{"
    for m in re.finditer(header, source, re.MULTILINE):
        depth, i = 1, m.end()
        while i < len(source) and depth:
            depth += {"{": 1, "}": -1}.get(source[i], 0)
            i += 1
        blocks.append(source[m.end():i])
    return blocks


def defines(path: Path, symbol: str) -> bool:
    """True when the file defines ``symbol`` (a mention, a call or a comment does not count). Rust methods are
    ``Type::method``, Python methods ``Class.method``."""
    source = path.read_text(encoding="utf-8")
    if path.suffix == ".py":
        return symbol in _python_symbols(source)
    source = re.sub(r"/\*.*?\*/|//[^\n]*", "", source, flags=re.DOTALL)
    owner, _, member = symbol.rpartition("::")
    if not owner:
        return _rust_defines(source, member)
    return any(_rust_defines(block, member) for block in _rust_impl_blocks(source, owner))


def _inside(repo: Path, rel: object) -> Path | None:
    """The file at repo-relative ``rel``, or None."""
    if not isinstance(rel, str) or not rel:
        return None
    p = (repo / rel).resolve()
    return p if p.is_relative_to(repo.resolve()) and p.is_file() else None


def _keys(value: object, wanted: tuple[str, ...], where: str, optional: tuple[str, ...] = ()) -> list[str]:
    if not isinstance(value, dict):
        return [f"{where} must be a mapping with {', '.join(wanted)}"]
    out = [f"{where} misses `{k}`" for k in wanted if value.get(k) in (None, "")]
    out += [f"{where} has unknown key `{k}`" for k in value if k not in wanted and k not in optional]
    return out


def _check_impl(impl: object, repo: Path) -> list[str]:
    if not isinstance(impl, list) or not impl:
        return ["`impl` must be a non-empty list"]
    out: list[str] = []
    for i, item in enumerate(impl):
        where = f"impl[{i}]"
        bad = _keys(item, IMPL, where)
        if bad:
            out += bad
            continue
        if item["stage"] not in STAGES:
            out.append(f"{where}: stage {item['stage']!r} not in {sorted(STAGES)}")
        suffix = {"rust": ".rs", "python": ".py"}.get(item["language"])
        path = _inside(repo, item["path"])
        if path is None:
            out.append(f"{where}: path {item['path']!r} does not exist")
        elif path.suffix != suffix:
            out.append(f"{where}: language {item['language']!r} does not match {item['path']!r}")
        elif not defines(path, str(item["symbol"])):
            out.append(f"{where}: symbol {item['symbol']!r} is not defined in {item['path']}")
    return out


def _check_causality(value: object, repo: Path) -> list[str]:
    if isinstance(value, dict):
        reason = value.get("none")
        if set(value) == {"none"} and isinstance(reason, str) and reason.strip():
            return []
        return ["`causality_test` without a test must be {none: \"reason\"}"]
    if not isinstance(value, str) or "::" not in value:
        return ["`causality_test` must be \"path::test_function\" or {none: \"reason\"}"]
    rel, _, test = value.partition("::")
    path = _inside(repo, rel)
    if path is None:
        return [f"causality test path {rel!r} does not exist"]
    if not (test.startswith("test_") and path.suffix == ".py" and defines(path, test)):
        return [f"causality test {test!r} is not a test function of {rel}"]
    return []


def _check_entry(e: Entry, repo: Path) -> list[str]:
    out = [f"misses `{f}`" for f in FIELDS if e.get(f) is None or e.get(f) == ""]
    out += [f"unknown field `{k}`" for k in e if k not in FIELDS and k not in OPTIONAL]
    if out:
        return out
    if not isinstance(e["version"], int) or isinstance(e["version"], bool) or e["version"] < 1:
        out.append("`version` must be a positive integer")
    out += _check_impl(e["impl"], repo)

    inputs, sampling, output = e["inputs"], e["sampling"], e["output"]
    out += _keys(inputs, INPUTS, "inputs") + _keys(sampling, SAMPLING, "sampling") + _keys(output, OUTPUT, "output")
    if isinstance(inputs, dict):
        stream = inputs.get("stream")
        if not isinstance(stream, list) or not stream or not all(s in STREAMS for s in stream):
            out.append(f"inputs.stream must be a list out of {sorted(STREAMS)}")
    if isinstance(sampling, dict) and sampling.get("kind") not in SAMPLING_KINDS:
        out.append(f"sampling.kind must be one of {sorted(SAMPLING_KINDS)}")
    if isinstance(output, dict) and output.get("type") not in OUTPUT_TYPES:
        out.append(f"output.type must be one of {sorted(OUTPUT_TYPES)}")

    if not isinstance(e["params"], list):
        out.append("`params` must be a list")
    else:
        for i, p in enumerate(e["params"]):
            out += _keys(p, PARAM, f"params[{i}]")
    if e["deterministic"] not in (True, False, UNKNOWN):
        out.append("`deterministic` must be true, false or unknown")
    out += _check_causality(e["causality_test"], repo)
    if not isinstance(e["consumers"], list):
        out.append("`consumers` must be a list")
    else:
        out += [f"consumer {c!r} does not exist" for c in e["consumers"] if _inside(repo, c) is None]
    return out


def problems(entries: list[Entry], repo: Path = REPO) -> list[str]:
    """Every problem as `name vN: what`; empty when the registry matches the code."""
    out: list[str] = []
    seen: set[tuple[str, str]] = set()
    for i, e in enumerate(entries):
        label = f"{e.get('name') or f'entry {i}'} v{e.get('version', '?')}"
        key = (str(e.get("name")), str(e.get("version")))
        if key in seen:
            out.append(f"{label}: name + version repeated")
        seen.add(key)
        out += [f"{label}: {m}" for m in _check_entry(e, repo)]
    return out


def count_unknown(value: object) -> int:
    """Leaf values that are exactly `unknown`."""
    if isinstance(value, dict):
        return sum(count_unknown(v) for v in value.values())
    if isinstance(value, list):
        return sum(count_unknown(v) for v in value)
    return int(value == UNKNOWN)


def _stage(e: Entry) -> str:
    return "+".join(sorted({i["stage"] for i in e["impl"]}))


def table(entries: list[Entry]) -> str:
    rows = [("name", "ver", "stage", "sampling", "output", "causality test")]
    for e in entries:
        test = e["causality_test"]
        rows.append((
            e["name"], str(e["version"]), _stage(e), e["sampling"]["kind"], e["output"]["type"],
            test.partition("::")[2] if isinstance(test, str) else "none",
        ))
    widths = [max(len(r[i]) for r in rows) for i in range(len(rows[0]))]
    return "\n".join("  ".join(c.ljust(w) for c, w in zip(r, widths)).rstrip() for r in rows)


def payload(entries: list[Entry]) -> dict[str, Any]:
    """What the dashboard renders: one flat object per signal, in file order."""
    signals = []
    for e in entries:
        test = e["causality_test"]
        signals.append({
            "name": e["name"],
            "version": e["version"],
            "stage": _stage(e),
            "impl": [f"{i['path']}::{i['symbol']}" for i in e["impl"]],
            "inputs": e["inputs"],
            "sampling": e["sampling"],
            "params": e["params"],
            "output": e["output"],
            "warmup": e["warmup"],
            "known_at": e["known_at"],
            "deterministic": e["deterministic"],
            "causality_test": test if isinstance(test, str) else None,
            "no_test_reason": None if isinstance(test, str) else test["none"],
            "parity": e["parity"],
            "consumers": e["consumers"],
            "evidence": e["evidence"],
            "notes": e.get("notes"),
        })
    return {"count": len(signals), "unknown_fields": count_unknown(entries), "signals": signals}


def publish(entries: list[Entry], conn: Any = None) -> None:
    """Upsert the `signals` research result; ``conn`` None = the database of `common/mmdb.py`."""
    from common import mmdb  # noqa: PLC0415 - psycopg2 only when publishing

    mmdb.publish(KIND, payload(entries), conn=conn)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog="python -m lab signals", description="check and show the signal registry")
    ap.add_argument("--publish", action="store_true", help="write the research_results row of kind `signals`")
    ap.add_argument("--file", type=Path, default=REGISTRY, help="registry file (default: lab/signals.yaml)")
    args = ap.parse_args(argv)
    try:
        entries = load(args.file)
    except ValueError as e:
        print(f"signals: {e}", file=sys.stderr)
        return 1
    found = problems(entries)
    if found:
        print("\n".join(found), file=sys.stderr)
        print(f"signals: {len(found)} problem(s), nothing published", file=sys.stderr)
        return 1
    print(table(entries))
    print(f"{len(entries)} signals, {count_unknown(entries)} fields `{UNKNOWN}`")
    if args.publish:
        publish(entries)
        print(f"published research_results kind `{KIND}`")
    return 0
