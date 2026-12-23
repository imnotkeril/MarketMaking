"""`python -m lab board [--all]`: the leaderboard of `lab_results` as markdown (F4-06), sorted as the /lab page sorts it:
verdict (`evidence`, `no evidence`, `negative`, other) then DSR descending. `--all` adds registered versions with no result.

Every number is read from `lab_results.metrics` as `python -m lab eval` wrote it; trial counts come from `lab_trial_counts`
at print time (a run added after the evaluation shows here before the next eval). The correlation column is also computed at
print time, from the stored out-of-sample series (`lab.validation.correlation`); it informs only. The status column is read at
print time too (`python -m lab status`, `-` on a database without `lab_status`), with a mark when the stored forward check
of the row raised its decay flag.
"""
import argparse
import sys

from lab import registry, status
from lab.validation import correlation

ORDER = {"evidence": 0, "no evidence": 1, "negative": 2}
HEAD = ("hypothesis", "status", "kind", "data", "trials fam / glob", "OOS trades", "net bps retail [95 % CI]", "net bps chosen [CI]",
        "Sharpe per period", "DSR", "PBO", "q", "MDE bps", "forward (trades, bps)", "capacity", "parity", "gate", "verdict",
        "largest correlation (info only)")

SQL = """
SELECT h.id, h.version, h.family, h.spec ->> 'kind', r.verdict, r.metrics,
       (SELECT trials FROM lab_trial_counts t WHERE t.scope = 'family' AND t.key = h.family),
       (SELECT trials FROM lab_trial_counts t WHERE t.scope = 'global')
FROM lab_hypotheses h {join} lab_results r ON r.hypothesis_id = h.id AND r.hypothesis_version = h.version
"""


def _n(v, fmt="{:.2f}"):
    return "-" if v is None else fmt.format(v)


def _ci(mean, ci):
    if mean is None:
        return "-"
    if not ci or ci[0] is None:
        return _n(mean)
    return f"{mean:.2f} [{ci[0]:.2f}, {ci[1]:.2f}]"


def _status(key, statuses, m):
    value = "-" if statuses is None else (statuses.get(key) or {}).get("status", status.DEFAULT)
    check = m.get("forward_check") or {}
    return f"{value}, DECAY ({check['windows_looked_at']} w)" if check.get("decay") else value


def row(r, found=None, statuses=None):
    hid, ver, _fam, kind, verdict, m, tf, tg = r
    m = m or {}
    data = f"{(m.get('data_from') or '')[:10]} .. {(m.get('data_to') or '')[:10]}" if m.get("data_from") else "-"
    chosen = _ci(m.get("net_bps_chosen"), m.get("net_bps_chosen_ci"))
    if m.get("fee_tier_chosen") and chosen != "-":
        chosen = f"{m['fee_tier_chosen']}: {chosen}"
    fwd = "-" if m.get("forward_since") is None else f"{m.get('forward_trades', 0)}, {_n(m.get('forward_net_bps'))}"
    cap = m.get("capacity_share")
    sharpe = _n(m.get("sharpe"), "{:.3f}")
    if sharpe != "-" and m.get("sharpe_period"):
        sharpe += "/" + m["sharpe_period"][0]  # /h hourly series, /d daily
    return (f"{hid}@v{ver}", _status((hid, ver), statuses, m), kind or "-", data, f"{tf or 0} / {tg or 0}", _n(m.get("oos_trades"), "{}"),
            _ci(m.get("net_bps_retail"), m.get("net_bps_retail_ci")), chosen, sharpe,
            _n(m.get("dsr"), "{:.3f}"), _n(m.get("pbo"), "{:.2f}"), _n(m.get("bh_q"), "{:.3f}"), _n(m.get("mde_bps")),
            fwd, "-" if cap is None else f"{cap:.2e}", m.get("engine_parity") or "-",
            m.get("gate") or "-", verdict or "not evaluated", correlation.cell(f"{hid}@v{ver}", found or {}, m))


def sort_key(r):
    m = r[5] or {}
    dsr = m.get("dsr")
    return (ORDER.get(r[4], 3 if r[4] else 4), -(dsr if dsr is not None else -1e9), r[0], r[1])


def render(rows, statuses=None):
    """`statuses`: `status.latest` of the database; None = it has no `lab_status`."""
    lines = ["| " + " | ".join(HEAD) + " |", "|" + "---|" * len(HEAD)]
    found = correlation.largest({f"{r[0]}@v{r[1]}": r[5] for r in rows})
    lines += ["| " + " | ".join(row(r, found, statuses)) + " |" for r in sorted(rows, key=sort_key)]
    return "\n".join(lines)


def fetch(conn, include_unevaluated=False):
    with conn.cursor() as cur:
        cur.execute(SQL.format(join="LEFT JOIN" if include_unevaluated else "JOIN"))
        return cur.fetchall()


def main(argv):
    ap = argparse.ArgumentParser(prog="python -m lab board")
    ap.add_argument("--all", action="store_true", help="also list registered versions without a result")
    a = ap.parse_args(argv)
    conn = registry.connect()
    rows = fetch(conn, a.all)
    print(render(rows, status.latest(conn)) if rows else "(no evaluated hypotheses)")
    print("\nVerdict rule (plan F4): evidence = retail CI > 0, DSR >= 0.95, PBO <= 0.2, q <= 0.10, >= 30 OOS trades,"
          " engine parity passed (event), taker repricing (plugin). 'no evidence' mostly means the sample is too short.")
    print(f"Correlation (information only, not part of the verdict): out-of-sample net P&L of each row against every other one,"
          f" on the hours or days both cover, with a 95 % block bootstrap interval. |r| > {correlation.FLAG_ABS_R} = not"
          f" independent; under {correlation.MIN_DAYS} common days there is no number.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
