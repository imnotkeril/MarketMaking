"""F4-11 setups: every registered grid set is accepted by its setup, helpers give known answers, signals stay causal."""
import importlib

import numpy as np
import pandas as pd
import pytest

from lab import registry
from lab.engine.event import EventHypothesis
from lab.run import hypothesis_impl, param_sets
from lab.setups import _perp as P
from lab.setups import h01


@pytest.mark.parametrize("hid", ["H01", "H02", "H03", "H04"])
def test_setup_resolves_and_grid_size_matches_yaml(hid):
    spec = registry.load_spec(registry.HYPOTHESES_DIR / f"{hid}.yaml")
    impl = hypothesis_impl(spec)
    assert isinstance(impl, EventHypothesis)
    assert len(param_sets(spec)) == spec["grid"]["sets"] == 8


def test_helpers_known_answers():
    t = np.array([0, 100_000, 250_000, 310_000, 400_000, 620_000], dtype=np.int64)
    p = P.Prints.of(t, [10, 12, 9, 11, 13, 20], [1, 1, 1, 2, 1, 1], [True] * 6)
    om, o, hi, lo, c, v = P.bars_from_prints(p)
    assert om.tolist() == [0, 300_000]  # the last, still open bar is dropped
    assert (o.tolist(), hi.tolist(), lo.tolist(), c.tolist(), v.tolist()) == ([10, 11], [12, 13], [9, 11], [9, 13], [3, 3])
    assert P.segment_of([(0, 100), (200, 400)], 300, 50) == 400
    assert P.segment_of([(0, 100), (200, 400)], 220, 50) is None  # look-back not inside one segment
    assert P.size_usd("BTCUSDT", 0.0008) == 200_000
    assert P.size_usd("BTCUSDT", 0.0001) == 320_000  # capped
    assert P.size_usd("SOLUSDT", 0.002) == 80_000


def test_h01_spike_cancels_on_band_volume():
    # density at 100; quiet band for 31 min, then a print in the band at t + 5 s -> spike (base 0, volume > 0)
    ts = np.array([0, 60_000, 1_900_000, 1_905_000], dtype=np.int64)
    px = np.array([105.0, 105.0, 105.0, 100.1])
    qty = np.ones(4)
    cum = np.r_[0.0, np.cumsum(qty)]
    assert h01._spike(ts, px, cum, 1_900_000, 100.0, None) == 1_905_000
    assert h01._spike(ts, px, cum, 1_900_000, 100.0, 1_902_000) == 1_902_000  # an earlier pulled cancel wins
    assert h01._spike(ts, np.full(4, 105.0), cum, 1_900_000, 100.0, None) is None


def test_setup_modules_import_without_database():
    for m in ("h01", "h02", "h03", "h04"):
        assert importlib.import_module(f"lab.setups.{m}").HYPOTHESIS is not None
