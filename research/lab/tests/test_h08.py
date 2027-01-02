"""H08 (INT-P06): pair walk-forward. Synthetic frames; the database test needs `LAB_TEST_DSN`."""
import numpy as np
import pandas as pd
import pytest
from conftest import LAB_DOWN, LAB_UP, apply_sql

from lab import registry
from lab import run as lab_run
from lab.engine import bars
from lab.engine.bars import BarData, funding_frame
from lab.eval import evaluate, run_eval, write as write_result
from lab.setups import h08

T0 = pd.Timestamp("2026-01-01", tz="UTC")
DAY = pd.Timedelta(days=1)
COINS = ("AAA", "BBB", "CCC", "DDD")
INST = [f"binance_usdm:{c}" for c in COINS]
SPEC = registry.load_spec(registry.HYPOTHESES_DIR / "H08.yaml")
PARAMS = lab_run.param_sets(SPEC)[0]


def small_spec():
    """H08 on four coins with 40 train days and 10-day blocks."""
    s = {**SPEC, "id": "TH8", "family": "TEST-H8",
         "data_spec": {**SPEC["data_spec"], "instruments": list(COINS), "from": "2026-01-01"},
         "walk_forward": {"test_days": 10, "train_days": 40}}
    axes = {**SPEC["grid"]["axes"], "train_bars": {"values": [960]}}
    return registry._normalise({**s, "grid": {"sets": 1, "axes": axes}})


def series(close, start=T0):
    o = np.concatenate(([close[0]], close[:-1]))
    return pd.DataFrame({"open_time": pd.date_range(start, periods=len(close), freq="h"), "open": o,
                         "high": np.maximum(o, close), "low": np.minimum(o, close), "close": close, "volume": 1.0,
                         "quote_volume": 1.0, "trades": 1, "taker_buy_volume": 0.5})


class Store:
    def __init__(self, frames):
        self.frames = frames

    def load(self, venue, symbol, interval, start, end, *, conn=None):  # noqa: ARG002
        df = self.frames[f"{venue}:{symbol}"]
        return df[(df["open_time"] >= start) & (df["open_time"] < end)].reset_index(drop=True), []

    def funding(self, venue, symbol, start, end, *, conn=None):  # noqa: ARG002
        t = pd.date_range(T0, T0 + 120 * DAY, freq="8h")
        df = funding_frame([(x, 1e-5) for x in t])
        return df[(df["funding_time"] >= start) & (df["funding_time"] < end)].reset_index(drop=True)


def market(seed, *, planted, days=100):
    """Four random walks; with `planted` the second coin is the first one times a mean-reverting noise (half-life ~ 12 h)."""
    rng = np.random.default_rng(seed)
    n = days * 24
    logs = [np.log(100) + np.cumsum(rng.normal(0, 0.01, n)) for _ in COINS]
    if planted:
        noise, phi = np.zeros(n), 0.5 ** (1 / 12)
        for i in range(1, n):
            noise[i] = phi * noise[i - 1] + rng.normal(0, 0.005)
        logs[0] = logs[1] + noise
    return {k: series(np.exp(v)) for k, v in zip(INST, logs, strict=True)}


def walk(frames, spec=None, blocks=range(5, 9)):
    spec = spec or small_spec()
    out = []
    for k in blocks:
        window = (T0 + 10 * k * DAY, T0 + 10 * (k + 1) * DAY)
        r = bars.run(spec, lab_run.param_sets(spec)[0], window=window, hypothesis=h08.HYPOTHESIS, loader=Store(frames))
        out.append({"id": k + 1, "params_hash": registry.params_hash(lab_run.param_sets(spec)[0]), "fold": k,
                    "params": {}, "window_start": window[0], "window_end": window[1], "status": "ok",
                    "metrics": r["metrics"]})
    return out


def test_spec_is_one_set_and_counts_every_pair():
    n = len(SPEC["data_spec"]["instruments"])
    assert n == 49 and SPEC["grid"]["sets"] == 1 == len(lab_run.param_sets(SPEC))
    assert SPEC["trials"]["count"] == 1 + n * (n - 1) // 2
    p = bars.plan(SPEC)
    assert PARAMS["train_bars"] == p.train_days * 24
    assert PARAMS["time_stop_half_lives"] * PARAMS["max_half_life_h"] <= p.hold_bars
    assert PARAMS["order_cost_bps"] == 5 + p.slippage_bps
    assert [k for k, _ in bars.blocks(SPEC, "2024-07-29", "2026-12-16")] == list(range(7, 36))


def test_known_answer():
    assert bars.setup_known_answer(h08.HYPOTHESIS) == "passed"


def test_a_planted_pair_is_selected_earns_and_passes_the_gate():
    runs = walk(market(1, planted=True))
    states = [r["metrics"]["fit"]["state"] for r in runs]
    assert all([p[:2] for p in s["pairs"]] == [INST[:2]] for s in states) and states[0]["coins"] == INST
    net = np.concatenate([r["metrics"]["per_trade_net_bps"] for r in runs])
    assert len(net) >= 5 and net.mean() > 0 and (net > 0).mean() > 0.5
    for r in runs:
        gate = r["metrics"]["gate"]
        assert gate["known_answer"] == "passed"
        assert gate["causality"] == "passed" or (gate["causality"] == "untested" and not r["metrics"]["trades"])
    assert "passed" in {r["metrics"]["gate"]["causality"] for r in runs}
    res = evaluate(small_spec(), runs, family_trials=7)
    assert res["gate"] == "passed" and res["oos_trades"] > 0 and res["net_bps_retail"] > 0 and res["trials_family"] == 7


def test_random_walks_do_not_earn():
    trades, gross = 0, []
    for seed in (2, 3, 4):
        for r in walk(market(seed, planted=False), blocks=range(5, 9)):
            trades += r["metrics"]["trades"]
            gross += r["metrics"]["per_trade_net_bps"]
    # most blocks find nothing; what a false discovery trades does not pay
    assert trades < 30 and (not gross or np.mean(gross) < 100)


def test_prices_of_the_test_block_do_not_change_the_pairs():
    frames = market(1, planted=True)
    block = (T0 + 50 * DAY, T0 + 60 * DAY)
    changed = {}
    for k, df in frames.items():
        df = df.copy()
        late = df["open_time"] >= block[0] - bars.plan(small_spec()).purge
        df.loc[late, ["open", "high", "low", "close"]] *= np.random.default_rng(9).uniform(0.5, 2.0, (late.sum(), 1))
        changed[k] = df
    a, b = (walk(f, blocks=[5])[0]["metrics"]["fit"] for f in (frames, changed))
    assert a == b and a["state"]["pairs"]


def test_the_engine_gate_catches_nothing_in_signals_over_the_block():
    """`assert_causal` of the check: perturbing and removing the future leaves every earlier signal as it was."""
    frames = market(1, planted=True)
    fund = {k: Store(frames).funding("binance_usdm", k.split(":")[1], T0, T0 + 100 * DAY) for k in INST}
    data = BarData("1h", frames, fund)
    params = lab_run.param_sets(small_spec())[0]
    state = h08.HYPOTHESIS.fit(data.between(T0 + 10 * DAY, T0 + 50 * DAY), params)
    view = data.between(T0 + 50 * DAY)
    base = h08.HYPOTHESIS.signals(view, params, state)
    got = bars.causality(h08.HYPOTHESIS, view, params, state, base, T0 + 50 * DAY, T0 + 100 * DAY, 0, n_cuts=16)
    assert got["causality"] == "passed" and got["violation"] is None


def test_delisted_and_thin_coins_are_not_eligible():
    full = pd.Series(1.0, index=pd.date_range(T0, periods=1000, freq="h"))
    closes = {"full": full, "dead": full.iloc[:950], "young": full.iloc[-500:], "empty": full.iloc[:0]}
    assert h08.eligible(closes, 1000, 0.9) == ["full"]


def test_pick_orders_by_p_and_caps_pairs_per_coin():
    def m(p, **kw):
        return {"p": p, "q": 0.01, "half_life_bars": 10.0, "beta": 1.0, "net_edge_bps": 5.0, **kw}

    rows = [("A/B", m(0.001)), ("A/C", m(0.002)), ("A/D", m(0.003)), ("B/C", m(0.004)), ("C/D", m(0.0001, q=0.2)),
            ("B/D", m(0.0001, half_life_bars=100.0)), ("D/E", m(0.0001, beta=-1.0)), ("E/F", m(0.0001, net_edge_bps=-1.0)),
            ("F/G", {"error": "x"})]
    assert [pair for pair, _ in h08.pick(rows, PARAMS)] == ["A/B", "A/C", "B/C"]
    assert [pair for pair, _ in h08.pick(rows, {**PARAMS, "top_pairs": 1})] == ["A/B"]


@pytest.fixture
def cleared(db):
    yield db
    db.rollback()
    apply_sql(db, LAB_DOWN)  # trial rows are not `test` runs: the next session would refuse this database as not scratch
    apply_sql(db, LAB_UP)


def test_every_scanned_pair_counts_as_a_trial(cleared):
    db = cleared
    spec = {**small_spec(), "id": "TH8T"}
    registry.register(db, spec)
    write = lab_run.db_writer(db, aux=False)
    for r in walk(market(1, planted=True), spec, blocks=[5, 6]):
        out = {"engine": "test", "status": "ok", "metrics": r["metrics"], "build_commit": "x", "config_hash": "c",
               "digest": "d", "output_path": None}
        write(spec, lab_run.param_sets(spec)[0], out, window=(r["window_start"], r["window_end"]), fold=r["fold"])
    assert h08.record_trials(db, "TH8T") == 6
    assert h08.record_trials(db, "TH8T") == 0
    assert registry.trial_count(db, "TH8T", 1) == 7
    with db.cursor() as cur:
        cur.execute("SELECT metrics FROM lab_runs WHERE hypothesis_id = 'TH8T' AND params ->> 'pair' = 'AAA/BBB'")
        assert cur.fetchone()[0] == {"scan_candidate": True, "blocks_scanned": 2, "blocks_selected": 2}
    db.rollback()
    stored, res = run_eval(db, "TH8T")  # what `lab eval` does: the pair rows are trials, never data
    write_result(db, stored, res)
    assert res["trials_family"] == 7 and res["runs_used"] == 2 and res["gate"] == "passed"
    with db.cursor() as cur:
        cur.execute("SELECT trials, verdict FROM lab_results WHERE hypothesis_id = 'TH8T'")
        assert cur.fetchone() == (7, res["verdict"])


@pytest.mark.parametrize("bad", [{}, {"state": None}])
def test_trials_need_the_stored_coins(bad):
    with pytest.raises(ValueError if not bad else TypeError):
        h08.scanned([{"id": 1, "fold": 0, "status": "ok", "metrics": {"fit": bad}}])
