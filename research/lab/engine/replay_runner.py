"""Replay runner (F4-05): runs a Rust strategy plug-in through `replay --source pf` for one (parameter set, fold window).

Dispatched by `lab run` for `kind: plugin` (`RUNNERS['plugin'] = 'lab.engine.replay_runner:run'`):

    run(spec, params, window=(start, end), fold=N, conn=data_conn, **options) -> {engine, status, metrics, digest,
                                                                                   config_hash, output_path}

What it does, per call:
  1. instance files: the committed base config (`spec.plugin.base_config`, pinned by `base_config_git_blob`) with ONLY the
     grid keys of `params` changed under `params` (values as strings, as in the committed files) and `instruments` set to
     one instrument of `data_spec.instruments`; a base with several instruments (pairs) stays one instance; plus
     `paper_cross_fill: true`, the default of new research (see `cross_fill`);
  2. windows: the fold window cut at the holes of the recording (`lab.data.pf.segments`, a gap > 16 s ends a segment), pieces
     under 1 h are dropped; each piece starts cold with a fresh deposit (F3-21). `plugin.warmup_mins` (pairs: 480) is spent
     INSIDE the piece with orders muted, so no order is placed before the window start and no data before it is read;
  3. one `replay` per (instance, piece) in the Docker image `f332-rust:1.96` (`--offline`, own target volume, read-only
     database connection), the binary built from the commit of this checkout;
  4. parsing `summary.json`, `fills.csv`, `equity.csv`; markouts 5 / 30 / 300 s from `pf_book` mids (`ts_local`, the clock
     `replay` runs on); P&L per UTC hour from the equity curve.

`metrics` keys that overlap with the event engine (`lab.engine.event`): `trades` (round trips, flat to flat, plus the
inventory open at each piece end as one marked trip, F4-16; funding inside), `per_hour_net_bps`
(UTC hours of the window, all instances summed, in bps of ONE deposit), `mean_markout_{5,30,300}s_bps` (notional-weighted, all
fills), `fee_tiers`. Plugin extras: `replays[]` (digest of each), `fills`, `maker_fills`, `pnl_usd`, `fees_usd`, `notional_usd`,
`markout_{maker,taker}_{h}s_bps`, `exit_*`/`open_at_end`, `skipped[]`.

The run digest is the sha256 of the list of (instance, from, to, replay digest). Taker repricing (plan rule 2, check.py method)
and the vip3 tier are NOT applied here: that is evaluation (F4-06).
"""
import hashlib
import json
import os
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
from decimal import Decimal
from pathlib import Path

import numpy as np
import pandas as pd
import yaml

from lab import registry
from lab.data import db as datadb
from lab.data import pf

ENGINE = "replay"
REPO = Path(__file__).resolve().parents[3]
IMAGE = os.environ.get("LAB_REPLAY_IMAGE", "f332-rust:1.96")
TARGET_VOLUME = os.environ.get("LAB_REPLAY_VOLUME", "mm-f405")
REGISTRY_VOLUME = "mm-cargo-reg"
NETWORK = os.environ.get("LAB_REPLAY_NETWORK", "marketmaking_default")
DB_HOST = "timescaledb:5432"
DEFAULT_OUT = REPO / "research" / "f3_plugins" / "out" / "lab"  # git-ignored (research/f3_plugins/.gitignore: out/)
MARKOUTS_S = (5, 30, 300)
MARKOUT_TOLERANCE = pd.Timedelta(seconds=5)
MIN_PIECE = timedelta(hours=1)
FEE_TIERS = ("retail",)
RUST_SOURCES = ("crates", "migrations", "Cargo.toml", "Cargo.lock")
# Registered before cross fills became the default (2026-12-23): these keep the fill model their stored runs used.
WITHOUT_CROSS_FILL = frozenset({("H05", 1), ("H06", 1), ("H07", 1)})


class ReplayError(RuntimeError):
    pass


# -- helpers --------------------------------------------------------------------------------------------------------

def _utc(t):
    return pf._utc(t)  # noqa: SLF001 - str / naive datetime -> aware UTC


def _iso(t):
    return _utc(t).strftime("%Y-%m-%dT%H:%M:%SZ")


def _posix(p):
    return str(Path(p).resolve()).replace("\\", "/")


def _git(*args, cwd=REPO):
    done = subprocess.run(["git", *args], capture_output=True, text=True, cwd=cwd, check=False)
    if done.returncode:
        raise ReplayError(f"git {' '.join(args)}: {done.stderr.strip()}")
    return done.stdout.strip()


def _plugin(spec):
    p = spec.get("plugin")
    if not p or not p.get("base_config"):
        raise ReplayError(f"{spec.get('id')}: spec has no plugin.base_config (kind plugin)")
    return p


def _num(v, default=0):
    if isinstance(v, dict):
        v = v.get("value", default)
    return default if v is None else v


# -- instance files -------------------------------------------------------------------------------------------------

def load_base(spec, repo=REPO):
    """The committed base config; refuses when the file is not the blob the spec was written against."""
    plugin = _plugin(spec)
    path = Path(repo) / plugin["base_config"]
    want = plugin.get("base_config_git_blob")
    got = _git("hash-object", str(path), cwd=repo)
    if want and got != want:
        raise ReplayError(f"{plugin['base_config']} is blob {got}, the spec was written against {want}")
    return yaml.safe_load(path.read_text(encoding="utf-8"))


def cross_fill(spec):
    """Do resting orders fill when the recorded opposite side crosses them (`paper_cross_fill`, SIM-01)? On, unless the spec says
    `plugin.paper_cross_fill: false` or is one of `WITHOUT_CROSS_FILL`."""
    said = _plugin(spec).get("paper_cross_fill")
    if said is None:
        return (spec.get("id"), spec.get("version")) not in WITHOUT_CROSS_FILL
    if not isinstance(said, bool):
        raise ReplayError(f"{spec.get('id')}: plugin.paper_cross_fill is {said!r}, not true or false")
    return said


def instance_specs(spec, base, params):
    """One instance (dict) per run unit: `[(label, instance_dict, symbols)]`.

    Only the grid keys under `params` change (values as str), and `paper_cross_fill` is set as `cross_fill` says.
    One instance per instrument of `data_spec.instruments`
    when the base trades one instrument; a base with several instruments (pairs) is one instance as committed.
    The id stays the base id for the base's own instrument (a replay digest contains it, so F3-21 digests stay
    comparable) and becomes `<base id>-<symbol>` for any other instrument.
    """
    axes = list(((spec.get("grid") or {}).get("axes")) or {})
    unknown = sorted(set(params) - set(axes))
    if unknown:
        raise ReplayError(f"{spec['id']}: parameters {unknown} are not grid axes")
    venue = spec["data_spec"]["venue"]
    base_instr = list(base["instruments"])
    if len(base_instr) > 1:
        targets = [base_instr]
    else:
        kind = base_instr[0].split(":", 2)[2] if base_instr[0].count(":") >= 2 else "perp"
        targets = [[f"{venue}:{s}:{kind}"] for s in spec["data_spec"]["instruments"]]
    out = []
    cross = cross_fill(spec)
    for instr in targets:
        inst = json.loads(json.dumps(base))
        inst.pop("paper_cross_fill", None)  # off is left out, as the engine stores it
        if cross:
            inst["paper_cross_fill"] = True
        inst["params"] = {**inst.get("params", {}), **{k: str(v) for k, v in params.items()}}
        inst["instruments"] = list(instr)
        symbols = [i.split(":")[1] for i in instr]
        if instr != base_instr:
            inst["id"] = f"{base['id']}-{symbols[0].lower()}"
        out.append((inst["id"], inst, symbols))
    return out


def diff_keys(base, inst):
    """Top-level / params keys that differ between a generated instance and its base (test and audit helper)."""
    keys = set()
    for k in set(base) | set(inst):
        if k == "params":
            bp, ip = base.get("params", {}), inst.get("params", {})
            keys |= {f"params.{x}" for x in set(bp) | set(ip) if bp.get(x) != ip.get(x)}
        elif base.get(k) != inst.get(k):
            keys.add(k)
    return keys


# -- windows --------------------------------------------------------------------------------------------------------

def pieces(window, *, conn=None, segments=None, venue="binance_usdm", symbols=None, warmup=0):
    """Replay windows `(from, to, warmup_mins)` and the skipped ones `{from, to, reason}` of a fold window.

    `segments`: explicit list of (start, end) instead of the recorded ones (`False`: no cut, the window is one piece).
    The warmup sits at the start of a piece: `from` = piece start + warmup, so nothing before the window is read.
    """
    ws, we = _utc(window[0]), _utc(window[1])
    if segments is False:
        cut = [(ws, we)]
    elif segments is not None:
        cut = [(max(_utc(a), ws), min(_utc(b), we)) for a, b in segments]
    else:
        if conn is None:
            raise ReplayError("a data connection is needed to cut the window at the holes (or pass segments)")
        cut = [(max(s.start, ws), min(s.end, we)) for s in pf.segments(conn, venue, ws, we, symbols=symbols)]
    keep, skipped = [], []
    wu = timedelta(minutes=warmup)
    for a, b in cut:
        if b <= a:
            continue
        if b - (a + wu) < MIN_PIECE:
            skipped.append({"from": _iso(a), "to": _iso(b), "reason": f"under 1 h left after the {warmup} min warmup"})
            continue
        keep.append((a + wu, b, warmup))
    return keep, skipped


# -- docker ---------------------------------------------------------------------------------------------------------

def _docker(args, **kw):
    return subprocess.run(["docker", *args], capture_output=True, text=True, **kw)


def _in_rust(extra, command, repo=REPO):
    return ["run", "--rm", "-v", f"{_posix(repo)}:/src", "-v", f"{TARGET_VOLUME}:/src/target", "-w", "/src", *extra, IMAGE, *command]


def source_key(repo=REPO, commit="HEAD"):
    """Hash of what the replay binary is compiled from at `commit`: the same for commits that only differ elsewhere."""
    return hashlib.sha256(_git("rev-parse", *(f"{commit}:{p}" for p in RUST_SOURCES), cwd=repo).encode()).hexdigest()[:16]


def binary(repo=REPO, *, build=True):
    """(name of the replay binary in the target volume, commit it stands for). Built once per state of `RUST_SOURCES`.

    The volume is shared by all checkouts, and cargo compares file times only: sources of an older checkout look fresh to it,
    and it would hand out the binary of another branch; new migrations, compiled in, it does not see at all. So the workspace crates are always cleaned before a build (the
    dependencies stay), one build at a time, and the result is kept as `replay_src_<source_key>`."""
    repo = Path(repo)
    if _git("status", "--porcelain", "--", *RUST_SOURCES, cwd=repo):
        raise ReplayError("the Rust sources have uncommitted changes: the replay binary would not match a commit")
    commit = _git("rev-parse", "HEAD", cwd=repo)
    name = f"replay_lab_{commit[:12]}"
    kept = f"replay_src_{source_key(repo, commit)}"
    # `name` may exist from before `kept` did, with other sources in it: it is always made equal to `kept`
    link = (f"test -x {kept} || exit 3; cmp -s {kept} {name} || {{ cp {kept} {name}.$$; mv -f {name}.$$ {name}; }}")
    have = _docker(_in_rust([], ["bash", "-c", f"cd target/release 2>/dev/null || exit 3; {link}"], repo))
    if have.returncode == 0:
        return name, commit
    if have.returncode != 3:
        raise ReplayError(f"looking for the replay binary failed: {have.stderr.strip()[-400:]}")
    if not build:
        raise ReplayError(f"{name} is not built")
    _docker(["volume", "create", TARGET_VOLUME])
    cmd = ["bash", "-c", "set -e; exec 9>target/.lab_build.lock; flock 9; cargo clean --offline --release --quiet -p bot_core -p shared_core;"
                         " cargo build --offline --release --quiet -j 3 -p bot_core --bin replay; cd target/release;"
                         f" cp replay {kept}.$$; mv -f {kept}.$$ {kept}; {link}"]
    done = _docker(_in_rust(["--memory", "6g", "--cpus", "3", "-v", f"{REGISTRY_VOLUME}:/usr/local/cargo/registry",
                             "-e", "SQLX_OFFLINE=true", "-e", "CARGO_INCREMENTAL=0", "-e", "CARGO_PROFILE_DEV_DEBUG=0"], cmd, repo))
    if done.returncode:
        raise ReplayError(f"replay build failed: {done.stderr.strip()[-400:]}")
    return name, commit


def run_replay(bin_name, instance_file, start, end, warmup, out_dir, repo=REPO):
    """One `replay --source pf`; returns the output directory. Read-only connection, paper only (nothing here can reach a venue)."""
    out_dir = Path(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    env_file = datadb.main_checkout() / ".env"
    instance_file = Path(instance_file)
    if out_dir.parent != instance_file.parent:
        raise ReplayError("the output directory must sit next to the instance file")
    script = (
        'set -a; . /run/mm.env; set +a; unset RUST_LOG; set -e; '
        f'"./target/release/{bin_name}" --db-url "postgres://${{POSTGRES_USER}}:${{POSTGRES_PASSWORD}}@{DB_HOST}/${{POSTGRES_DB}}" '
        '--source pf --instance "$1" --from "$2" --to "$3" --warmup-mins "$4" --out "$5" >/dev/null; '
        'gzip -1 -f "$5/decisions.log"')
    args = _in_rust(["--cpus", "1", "--memory", "2g", "--network", NETWORK, "-v", f"{_posix(env_file)}:/run/mm.env:ro",
                     "-v", f"{_posix(out_dir.parent)}:/work"],
                    ["bash", "-c", script, "x", f"/work/{instance_file.name}", _iso(start), _iso(end), str(int(warmup)),
                     f"/work/{out_dir.name}"], repo)
    done = _docker(args)
    if done.returncode:
        tail = (done.stderr.strip().splitlines() or ["no output"])[-1]
        raise ReplayError(f"replay failed ({out_dir.name}): {tail}")
    return out_dir


# -- parsing and metrics ---------------------------------------------------------------------------------------------

def read_outputs(out_dir):
    out_dir = Path(out_dir)
    summary = json.loads((out_dir / "summary.json").read_text(encoding="utf-8"))
    fills = pd.read_csv(out_dir / "fills.csv", dtype={"price": str, "qty": str, "fee": str})
    equity = pd.read_csv(out_dir / "equity.csv")
    for df, col in ((fills, "ts"), (equity, "ts")):
        df[col] = pd.to_datetime(df[col], utc=True, format="ISO8601")
    return summary, fills, equity


def funding_events(equity):
    """Funding increments [(ts, usd)] (P&L sign) from the cumulative `funding` column of `equity.csv`; [] without it."""
    if equity is None or equity.empty or "funding" not in equity:
        return []
    cum = equity["funding"].astype(float).to_numpy()
    inc = np.diff(np.r_[0.0, cum])
    return [(t, float(v)) for t, v in zip(equity["ts"], inc, strict=True) if v]


def marked_trips(fills, px=None, fees=None, *, funding=(), total=None, mark=None, end=None):
    """Trips flat to flat over all legs, marked (F4-15 R-01 / R-04): [(ts, pnl_usd, half_turnover_usd, marked)].

    Funding increments `[(ts, usd)]` go to the trip open at that time. Inventory still open after the last fill is one more
    trip, `marked` True, at `end` (default: the last fill): valued at `mark[instrument]` (default its last fill price), or,
    when `total` (the marked P&L of the whole piece in the same price / fee terms, e.g. `summary.stats.pnl`) is given, as
    `total - sum(closed trips)`, so the trips add up to the piece P&L exactly; a residual of a piece that ends flat (funding
    after the last flat point) goes into its last trip. Half turnover of the marked trip counts the open inventory at the
    mark price. `px` / `fees` default to the fills' own columns."""
    px = fills["price"].astype(float).to_numpy() if px is None else px
    fees = fills["fee"].astype(float).to_numpy() if fees is None else fees
    fund = sorted(((pd.Timestamp(t), float(v)) for t, v in funding if v), key=lambda x: x[0])
    out, held, last_px, cash, turn, k = [], {}, {}, 0.0, 0.0, 0
    for f, p, fee in zip(fills.itertuples(), px, fees, strict=True):
        ts = pd.Timestamp(f.ts)
        while k < len(fund) and fund[k][0] <= ts:
            cash += fund[k][1]
            k += 1
        sign = 1 if f.side == "buy" else -1
        q = float(f.qty)
        cash -= sign * float(p) * q + float(fee)
        turn += float(p) * q
        held[f.instrument] = held.get(f.instrument, Decimal(0)) + sign * Decimal(str(f.qty))
        last_px[f.instrument] = float(p)
        if not any(held.values()):
            out.append((ts, cash, turn / 2, False))
            cash, turn = 0.0, 0.0
    cash += sum(v for _, v in fund[k:])
    open_ = {i: float(q) for i, q in held.items() if q}
    if open_:
        mk = {i: float((mark or {}).get(i, last_px[i])) for i in open_}
        turn += sum(abs(q) * mk[i] for i, q in open_.items())
        pnl = cash + sum(q * mk[i] for i, q in open_.items())
        if total is not None:
            pnl = float(total) - sum(t[1] for t in out)
        t_end = pd.Timestamp(end) if end is not None else pd.Timestamp(fills["ts"].iloc[-1])
        out.append((t_end, pnl, turn / 2, True))
    elif total is not None and out:
        rest = float(total) - sum(t[1] for t in out)
        if abs(rest) > 1e-12:
            t, v, n, m = out[-1]
            out[-1] = (t, v + rest, n, m)
    return out


def trips(fills, equity=None, total=None):
    """P&L after fees and funding of every trip flat to flat over all legs, plus the open rest of the piece marked
    (see `marked_trips`; research/f3_plugins/check.py counted closed trips only)."""
    return [t[1] for t in marked_trips(fills, funding=funding_events(equity), total=total)]


def hourly_usd(equity, start, end):
    """Equity change per UTC hour [start, end) of the piece, 0 for hours outside it. `equity` has one row per minute."""
    eq = equity.set_index("ts")["equity"].astype(float)
    idx = pd.date_range(pd.Timestamp(start).floor("h"), pd.Timestamp(end), freq="h", inclusive="left", tz="UTC")
    if eq.empty:
        return pd.Series(0.0, index=idx)
    bounds = [max(pd.Timestamp(start), idx[0])] + list(idx[1:]) + [pd.Timestamp(end)]
    vals = []
    for b in bounds:
        before = eq[:b]
        vals.append(float(before.iloc[-1]) if len(before) else float(eq.iloc[0]))
    return pd.Series(np.diff(vals), index=idx)


def tops(conn, symbol, start, end, venue="binance_usdm"):
    """Best bid / ask of every recorded book of the span, indexed by `ts_local`."""
    lo, hi = _utc(start), _utc(end) + timedelta(seconds=max(MARKOUTS_S) + 10)
    df = datadb.frame(
        conn, "SELECT ts_local, bid_px[1] AS bid, ask_px[1] AS ask FROM pf_book WHERE venue = %s AND symbol = %s"
              " AND ts >= %s AND ts < %s AND ts_local >= %s AND ts_local < %s ORDER BY ts_local",
        (venue, symbol, lo - pf.MARGIN, hi + pf.MARGIN, lo, hi))
    df["ts_local"] = pd.to_datetime(df["ts_local"], utc=True)
    df["mid"] = (df["bid"].astype(float) + df["ask"].astype(float)) / 2
    return df[["ts_local", "mid"]].sort_values("ts_local").reset_index(drop=True)


def markouts(fills, conn, start, end, venue="binance_usdm"):
    """Markout of every fill, side-signed bps of the fill price, at 5 / 30 / 300 s: mid of the last recorded book at or before
    the horizon, at most 5 s old. A fill whose horizon lies beyond the last book (end of the piece) has no markout.
    Returns {(role, h): [sum(bps*notional), sum(notional), n]} over all fills of the piece."""
    sums = {}
    if fills.empty:
        return sums
    f = fills.copy()
    f["symbol"] = f["instrument"].str.split(":").str[1]
    f["px"] = f["price"].astype(float)
    f["q"] = f["qty"].astype(float)
    f["sign"] = np.where(f["side"] == "buy", 1.0, -1.0)
    for symbol, g in f.groupby("symbol"):
        book = tops(conn, symbol, start, end, venue)
        if book.empty:
            continue
        for h in MARKOUTS_S:
            due = g[["ts", "px", "q", "sign", "role"]].copy()
            due["due"] = (due["ts"] + pd.Timedelta(seconds=h)).astype("datetime64[ns, UTC]")
            due = due.sort_values("due")
            m = pd.merge_asof(due, book.rename(columns={"ts_local": "seen"}).astype({"seen": "datetime64[ns, UTC]"}),
                              left_on="due", right_on="seen", direction="backward", tolerance=MARKOUT_TOLERANCE)
            m = m[m["mid"].notna() & (m["due"] <= pd.Timestamp(end) + pd.Timedelta(seconds=MARKOUT_TOLERANCE.seconds))]
            bps = m["sign"] * (m["mid"] / m["px"] - 1) * 1e4
            notional = m["px"] * m["q"]
            for role, idx in (("all", m.index), *((r, m.index[m["role"] == r]) for r in ("maker", "taker"))):
                a = sums.setdefault((role, h), [0.0, 0.0, 0])
                a[0] += float((bps[idx] * notional[idx]).sum())
                a[1] += float(notional[idx].sum())
                a[2] += len(idx)
    return sums


def _clean(v):
    if isinstance(v, dict):
        return {str(k): _clean(x) for k, x in v.items()}
    if isinstance(v, (list, tuple)):
        return [_clean(x) for x in v]
    if isinstance(v, (np.integer,)):
        return int(v)
    if isinstance(v, (float, np.floating)):
        return float(v) if np.isfinite(v) else None
    return v


# -- run ------------------------------------------------------------------------------------------------------------

def run(spec, params, *, window, fold=None, conn=None, segments=None, out_dir=None, jobs=1, bin_name=None, commit=None,
        repo=REPO, keep_outputs=True, **_):
    """One (parameter set, fold window). See the module docstring. Raises on a failed replay (stored as a failed run)."""
    repo = Path(repo)
    plugin = _plugin(spec)
    ds = spec["data_spec"]
    venue = ds["venue"]
    base = load_base(spec, repo)
    insts = instance_specs(spec, base, params)
    warmup = int(_num(plugin.get("warmup_mins"), 0))
    all_symbols = sorted({s for _, _, syms in insts for s in syms})
    keep, skipped = pieces(window, conn=conn, segments=segments, venue=venue, symbols=all_symbols, warmup=warmup)
    ph = registry.params_hash(params)
    root = Path(out_dir) if out_dir else Path(os.environ.get("LAB_REPLAY_OUT", DEFAULT_OUT))
    run_dir = root / f"{spec['id']}_{ph[:12]}_f{'x' if fold is None else fold}_{_iso(window[0]).replace(':', '')}"
    if run_dir.exists():
        # a re-run of the same trial replaces its own outputs (they are derived, the lab_runs row is the record)
        import shutil  # noqa: PLC0415
        shutil.rmtree(run_dir)
    run_dir.mkdir(parents=True)
    metrics = {"skipped": skipped, "params": params, "warmup_mins": warmup, "instances": [i[0] for i in insts],
               "fee_tiers": list(FEE_TIERS)}
    if not keep:
        metrics.update({"trades": 0, "per_hour_net_bps": [], "error": "no usable piece in the window"})
        return {"engine": ENGINE, "status": "aborted", "metrics": _clean(metrics), "digest": None, "config_hash": None,
                "output_path": str(run_dir)}
    if bin_name is None:
        bin_name, commit = binary(repo)
    files = []
    for label, inst, _ in insts:
        f = run_dir / f"{label}.yaml"
        f.write_text(yaml.safe_dump(inst, sort_keys=False), encoding="utf-8")
        files.append((label, inst, f))
    units = [(label, inst, f, a, b, w) for label, inst, f in files for a, b, w in keep]

    def one(u):
        label, _, f, a, b, w = u
        d = run_replay(bin_name, f, a, b, w, run_dir / f"{label}_{_iso(a).replace(':', '')}", repo)
        return u, d

    with ThreadPoolExecutor(max_workers=max(1, int(jobs))) as ex:
        done = list(ex.map(one, units))

    replays, hours, tot = [], None, {"fills": 0, "maker_fills": 0, "pnl": Decimal(0), "fees": Decimal(0), "notional": Decimal(0),
                                     "funding": Decimal(0), "orders": 0, "holes": 0,
                                     "marked": 0}
    all_trips, mk, refused, open_end = [], {}, {}, {}
    deposit = None
    for (label, inst, f, a, b, w), d in done:
        summary, fills, equity = read_outputs(d)
        deposit = Decimal(summary["deposit"])
        replays.append({"instance": label, "from": _iso(a), "to": _iso(b), "warmup_mins": w, "digest": summary["digest"],
                        "fills": summary["fills"], "dir": d.name})
        tot["fills"] += summary["fills"]
        tot["maker_fills"] += summary["maker_fills"]
        tot["orders"] += summary["orders"]
        tot["holes"] += summary["holes"]
        tot["notional"] += Decimal(summary["notional"])
        tot["fees"] += Decimal(summary["fees"])
        tot["funding"] += Decimal(summary["stats"]["funding"])
        tot["pnl"] += Decimal(summary["stats"]["pnl"])
        for k, v in summary["refused"].items():
            refused[k] = refused.get(k, 0) + v
        if summary["positions"]:
            open_end[f"{label}@{_iso(b)}"] = summary["positions"]
        piece_trips = marked_trips(fills, funding=funding_events(equity), total=summary["stats"]["pnl"], end=b)
        all_trips += [t[1] for t in piece_trips]
        tot["marked"] += sum(t[3] for t in piece_trips)
        h = hourly_usd(equity, a, b)
        hours = h if hours is None else hours.add(h, fill_value=0.0)
        if conn is not None:
            for k, v in markouts(fills, conn, a, b, venue).items():
                s = mk.setdefault(k, [0.0, 0.0, 0])
                for i in range(3):
                    s[i] += v[i]
    ws, we = _utc(window[0]), _utc(window[1])
    idx = pd.date_range(ws.replace(minute=0, second=0, microsecond=0), we, freq="h", inclusive="left", tz="UTC")
    hours = (hours if hours is not None else pd.Series(dtype=float)).reindex(idx, fill_value=0.0)
    dep = float(deposit or 10000)
    metrics.update({
        "trades": len(all_trips), "trips_marked": tot["marked"], "trips_won": sum(x > 0 for x in all_trips), "fills": tot["fills"],
        "maker_fills": tot["maker_fills"], "orders": tot["orders"], "holes": tot["holes"], "refused": refused,
        "pnl_usd": float(tot["pnl"]), "fees_usd": float(tot["fees"]), "funding_usd": float(tot["funding"]),
        "notional_usd": float(tot["notional"]),
        "net_bps_of_notional": float(tot["pnl"] / tot["notional"] * 10000) if tot["notional"] else None,
        "mean_net_bps_retail": float(np.mean(all_trips) / dep * 1e4) if all_trips else None,
        "deposit_usd": dep, "hours": len(idx), "per_hour_net_usd": [round(float(x), 6) for x in hours],
        "per_hour_net_bps": [round(float(x) / dep * 1e4, 6) for x in hours],
        "hourly_mean_bps": float(hours.mean() / dep * 1e4) if len(hours) else None,
        "hourly_std_bps": float(hours.std(ddof=1) / dep * 1e4) if len(hours) > 1 else None,
        "open_at_end": open_end, "replays": replays, "binary": bin_name, "replay_commit": commit,
    })
    for h in MARKOUTS_S:
        for role in ("all", "maker", "taker"):
            s = mk.get((role, h))
            val = round(s[0] / s[1], 4) if s and s[1] else None
            metrics[f"mean_markout_{h}s_bps" if role == "all" else f"markout_{role}_{h}s_bps"] = val
            if s:
                metrics[f"markout_{role}_{h}s_n"] = s[2]
    rows = [[r["instance"], r["from"], r["to"], r["digest"]] for r in sorted(replays, key=lambda r: (r["instance"], r["from"]))]
    digest = hashlib.sha256(json.dumps(rows, separators=(",", ":")).encode()).hexdigest()
    conf = {"instances": [i[1] for i in insts], "pieces": [[_iso(a), _iso(b), w] for a, b, w in keep],
            "fees": hashlib.sha256((repo / "config" / "fees" / f"{venue}.yaml").read_bytes()).hexdigest(),
            "base_blob": plugin.get("base_config_git_blob"), "replay_commit": commit}
    config_hash = hashlib.sha256(json.dumps(conf, sort_keys=True, default=str).encode()).hexdigest()
    return {"engine": ENGINE, "status": "ok", "metrics": _clean(metrics), "digest": digest, "config_hash": config_hash,
            "output_path": str(run_dir)}
