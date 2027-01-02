"""Quantile scores: hand-calculated answers, a sample from a known distribution and bad input."""
import numpy as np
import pytest

from lab.validation.quantile import (
    calibration_table,
    interval_coverage,
    pinball_loss,
    pinball_skill,
    quantile_crossing,
    skill_score,
)

NAN = float("nan")


def test_pinball_by_hand():
    # y - q = 2 and -1 at level 0.9: 0.9 * 2 and 0.1 * 1
    assert pinball_loss([12.0, 9.0], [10.0, 10.0], 0.9)[0] == pytest.approx((1.8 + 0.1) / 2)
    q = np.array([[9.0, 11.0]])
    np.testing.assert_allclose(pinball_loss([12.0], q, [0.1, 0.9]), [0.3, 0.9])
    np.testing.assert_allclose(pinball_loss([3.0, 3.0], [3.0, 3.0], 0.5), [0.0])


def test_skill_against_a_baseline():
    assert skill_score(1.0, 4.0) == 0.75 and skill_score(4.0, 4.0) == 0.0 and skill_score(5.0, 4.0) == -0.25
    y = [1.0, 2.0, 3.0]
    assert pinball_skill(y, y, [0.0, 0.0, 0.0], 0.5) == 1.0
    # absolute errors halved: |y - q| = 0.5 against 1.0
    assert pinball_skill(y, [1.5, 2.5, 3.5], [2.0, 3.0, 4.0], 0.5) == pytest.approx(0.5)


def test_skill_uses_the_same_rows_for_model_and_baseline():
    y = [1.0, 100.0, 3.0]
    model, base = [1.5, 0.0, 3.5], [2.0, NAN, 4.0]
    assert pinball_skill(y, model, base, 0.5) == pytest.approx(0.5)
    np.testing.assert_allclose(pinball_loss([NAN, 2.0], [5.0, 1.0], 0.5), [0.5])


def test_coverage_by_hand():
    c = interval_coverage([0.0, 1.0, 2.0, 3.0, 9.0], [1.0] * 5, [3.0] * 5)
    assert (c.covered, c.below, c.above, c.mean_width, c.n) == (0.6, 0.2, 0.2, 2.0, 5)


def test_calibration_by_hand():
    q = np.tile([2.0, 4.0], (4, 1))
    low, high = calibration_table([1.0, 2.0, 3.0, 5.0], q, [0.25, 0.75])
    assert (low.level, low.observed, low.gap, low.n) == (0.25, 0.5, 0.25, 4)
    assert (high.observed, high.gap) == (0.75, 0.0)


def test_true_quantiles_of_a_normal_sample_are_calibrated():
    """100000 standard normal draws, seed 11; the standard error of a share is at most 0.0016, tolerance 0.005."""
    y = np.random.default_rng(11).standard_normal(100_000)
    levels = [0.05, 0.5, 0.95]
    q = np.tile([-1.6448536269514729, 0.0, 1.6448536269514722], (len(y), 1))
    for row in calibration_table(y, q, levels):
        assert abs(row.gap) < 0.005
    assert interval_coverage(y, q[:, 0], q[:, 2]).covered == pytest.approx(0.90, abs=0.005)
    assert pinball_skill(y, q, q + 0.5, levels) > 0, "the true quantiles beat shifted ones"


def test_crossing():
    q = [[1.0, 2.0, 3.0], [1.0, 0.5, 3.0], [4.0, 4.0, 1.0], [NAN, 0.0, 0.0]]
    c = quantile_crossing(q, [0.1, 0.5, 0.9])
    assert (c.rows, c.n, c.max_gap) == (2, 3, 3.0) and c.share == pytest.approx(2 / 3)
    assert quantile_crossing([1.0, 2.0], 0.5).rows == 0


@pytest.mark.parametrize(
    ("call", "message"),
    [
        (lambda: pinball_loss([1.0], [1.0], 0.0), "levels"),
        (lambda: pinball_loss([1.0], [[1.0, 2.0]], [0.9, 0.1]), "levels"),
        (lambda: pinball_loss([1.0], [1.0], [0.1, 0.9]), "T x 2"),
        (lambda: pinball_loss([1.0, 2.0], [1.0], 0.5), "one length"),
        (lambda: pinball_loss([np.inf], [1.0], 0.5), "infinite"),
        (lambda: pinball_loss([NAN], [1.0], 0.5), "no row"),
        (lambda: pinball_loss([], [], 0.5), "no row"),
        (lambda: pinball_loss([[1.0]], [1.0], 0.5), "one-dimensional"),
        (lambda: skill_score(1.0, 0.0), "baseline"),
        (lambda: skill_score(NAN, 1.0), "baseline"),
    ],
)
def test_bad_input_is_named(call, message):
    with pytest.raises(ValueError, match=message):
        call()
