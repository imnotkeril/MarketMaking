"""common.fees: lookups in the repo's real `config/fees/*.yaml` (read only) and the grouped-rate parser."""
from decimal import Decimal

import pytest

from common import fees as F


def test_plain_rates():
    assert F.maker_bps("binance_usdm", "retail") == 2.0
    assert F.taker_bps("binance_usdm", "vip3") == 3.2
    assert F.maker_bps("binance_spot", "retail_bnb") == 7.5
    assert F.maker_bps("okx_swap", "vip8") == -1.0
    assert F.maker_bps("mexc_spot", "retail") == 0.0


def test_grouped_rates_by_symbol():
    assert F.maker_bps("bybit_linear", "mm3", symbol="ETHUSDT") == -0.5
    assert F.maker_bps("bybit_linear", "mm3", symbol="BTC/USDT") == -0.5
    assert F.maker_bps("bybit_linear", "mm3", symbol="DOGEUSDT") == -0.6
    assert F.maker_bps("bybit_linear", "mm3") == -0.6  # no symbol -> the default rate
    assert F.taker_bps("bybit_linear", "pro6", symbol="BTCUSDT") == 1.25
    assert F.taker_bps("bybit_linear", "pro6", symbol="PEPEUSDT") == 1.5


def test_tier_metadata_and_errors():
    t = F.tier("bybit_linear", "mm1")
    assert t.what_if and isinstance(t.maker, dict) and t.maker["group1"] == Decimal("-0.20")
    assert "$10K" in F.tier("kraken_spot", "t3").requirement
    with pytest.raises(KeyError, match="no tier 'nope'"):
        F.tier("kraken_spot", "nope")
    with pytest.raises(ValueError):
        F.rate_bps("kraken_spot", "retail", role="both")


def test_load_all_has_a_retail_tier_everywhere_and_exact_decimals():
    allv = F.load_all()
    assert {"binance_spot", "binance_usdm", "bybit_linear", "okx_swap", "kraken_spot", "coinbase_spot"} <= set(allv)
    for v in allv.values():
        assert "retail" in v.tiers
    assert allv["binance_spot"].tiers["vip9"].maker == Decimal("1.1")


def test_parse_schedule_requires_retail():
    with pytest.raises(ValueError, match="no retail tier"):
        F.parse_schedule({"venue": "x", "tiers": [{"id": "vip", "maker_bps": "1", "taker_bps": "2"}]})


def test_fee_usd_and_rebate():
    assert F.fee_usd(10_000.0, 2.0) == pytest.approx(2.0)
    assert F.fee_usd(10_000.0, -0.5) == pytest.approx(-0.5)


def test_study_tier_tables_still_match_the_config():
    """The hand-written TIERS of BIG-05 / MM-P01 must equal the config files: a changed schedule fails here, loudly."""
    expect = {("binance", "binance_spot"): {"retail_bnb": 7.5, "vip9": 1.1},
              ("coinbase", "coinbase_spot"): {"retail": 25.0, "retail_intl": 9.0},
              ("kraken", "kraken_spot"): {"retail": 40.0, "t3": 22.0},
              ("binance_usdm", "binance_usdm"): {"retail": 2.0, "vip3": 1.2, "vip9": 0.0},
              ("okx_swap", "okx_swap"): {"retail": 2.0, "vip8": -1.0}}
    for (_, venue), tiers in expect.items():
        for tier_id, bps in tiers.items():
            assert F.maker_bps(venue, tier_id) == bps, (venue, tier_id)
    assert [F.maker_bps("bybit_linear", t, symbol="ETHUSDT") for t in ("retail", "pro1", "mm1", "mm3")] == [2.0, 0.0, -0.2, -0.5]
