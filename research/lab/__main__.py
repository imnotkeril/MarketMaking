"""`python -m lab <cmd> [args...]` runs `lab.<cmd>.main(args)`.

Later tasks add a module `lab/<cmd>.py` with `main(argv: list[str]) -> int | None`; this file never changes.
"""
import importlib
import pkgutil
import re
import sys
from pathlib import Path


def _commands():
    here = Path(__file__).resolve().parent
    return sorted(
        m.name for m in pkgutil.iter_modules([str(here)])
        if not m.ispkg and not m.name.startswith("_") and hasattr(importlib.import_module(f"lab.{m.name}"), "main")
    )


def main(argv=None):
    argv = list(sys.argv[1:] if argv is None else argv)
    if not argv or argv[0] in ("-h", "--help", "help"):
        print("usage: python -m lab <cmd> [args...]\ncommands: " + ", ".join(_commands()))
        return 0
    cmd, rest = argv[0], argv[1:]
    if not re.fullmatch(r"[a-z][a-z0-9_]*", cmd):
        print(f"lab: bad command {cmd!r}", file=sys.stderr)
        return 2
    try:
        mod = importlib.import_module(f"lab.{cmd}")
    except ModuleNotFoundError as e:
        if e.name != f"lab.{cmd}":
            raise
        print(f"lab: unknown command {cmd!r}; commands: " + ", ".join(_commands()), file=sys.stderr)
        return 2
    if not hasattr(mod, "main"):
        print(f"lab: module lab.{cmd} has no main()", file=sys.stderr)
        return 2
    rc = mod.main(rest)
    return 0 if rc is None else int(rc)


if __name__ == "__main__":
    sys.exit(main())
