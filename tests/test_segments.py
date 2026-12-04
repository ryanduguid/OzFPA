from sys import float_info

import pytest

from pyfpa.analysis.segments import (
    Segment,
    roll_up_segments,
    segment_pnl,
    segments_to_channels,
)


def _segs():
    # net sales + adjusted-EBITDA margin per segment (the disclosed metrics)
    return [
        Segment(name="PVG", net_sales=488_143.0, ebitda_margin=0.1276),
        Segment(name="AAG", net_sales=470_013.0, ebitda_margin=0.1187),
        Segment(name="SSG", net_sales=509_165.0, ebitda_margin=0.2114),
    ]


def test_segment_pnl_columns_and_math():
    df = segment_pnl(_segs())
    assert list(df.index) == ["PVG", "AAG", "SSG"]
    assert list(df.columns) == ["net_sales", "adjusted_ebitda", "ebitda_margin"]
    pvg = df.loc["PVG"]
    assert pvg["net_sales"] == 488_143.0
    assert pvg["adjusted_ebitda"] == pytest.approx(488_143.0 * 0.1276)
    assert pvg["ebitda_margin"] == pytest.approx(0.1276)


def test_segment_pnl_empty():
    df = segment_pnl([])
    assert df.empty
    assert list(df.columns) == ["net_sales", "adjusted_ebitda", "ebitda_margin"]


def test_roll_up_segments_totals():
    total = roll_up_segments(_segs())
    expected_sales = 488_143.0 + 470_013.0 + 509_165.0
    expected_ebitda = 488_143.0 * 0.1276 + 470_013.0 * 0.1187 + 509_165.0 * 0.2114
    assert total["net_sales"] == pytest.approx(expected_sales)
    assert total["adjusted_ebitda"] == pytest.approx(expected_ebitda)
    # margin recomputed from totals (revenue-weighted), NOT averaged
    assert total["ebitda_margin"] == pytest.approx(expected_ebitda / expected_sales)


def test_roll_up_empty_is_zero():
    total = roll_up_segments([])
    assert total["net_sales"] == 0.0
    assert total["adjusted_ebitda"] == 0.0
    assert total["ebitda_margin"] == 0.0


def test_segments_to_channels_applies_consolidated_cogs():
    segs = _segs() + [Segment(name="GROW", net_sales=100_000.0, growth_rate=0.05, ebitda_margin=0.10)]
    channels = segments_to_channels(segs, cogs_pct=0.69)
    assert [c.name for c in channels] == ["PVG", "AAG", "SSG", "GROW"]
    assert all(len(c.seasonality) == 12 for c in channels)
    assert all(c.cogs_pct == 0.69 for c in channels)  # consolidated rate applied to all
    pvg = channels[0]
    assert pvg.annual_revenue == 488_143.0
    assert pvg.growth_rate == 0.0
    assert channels[3].growth_rate == 0.05  # non-default growth carried through


@pytest.mark.parametrize("field", ["net_sales", "growth_rate", "ebitda_margin"])
@pytest.mark.parametrize("value", [float("inf"), float("-inf"), float("nan")])
def test_segment_requires_finite_assumptions(field, value):
    values = {"name": "Synthetic", "net_sales": 100.0, "ebitda_margin": 0.1}
    values[field] = value
    with pytest.raises(ValueError):
        Segment.model_validate(values)


def test_segment_pnl_refuses_finite_input_overflow():
    with pytest.raises(ValueError, match="adjusted_ebitda.*finite"):
        segment_pnl([Segment(name="Synthetic", net_sales=1e308, ebitda_margin=2)])


@pytest.mark.parametrize("sales, margin, column", [
    (1e308, 0.1, "net_sales"),
    (5e307, 2.0, "adjusted_ebitda"),
])
def test_segment_rollup_refuses_finite_row_total_overflow(sales, margin, column):
    segments = [Segment(name=name, net_sales=sales, ebitda_margin=margin) for name in ("A", "B")]
    with pytest.raises(ValueError, match=column + ".*finite"):
        roll_up_segments(segments)


def test_segment_large_finite_values_are_preserved():
    segments = [Segment(name="A", net_sales=5e307, ebitda_margin=0.1),
                Segment(name="B", net_sales=5e307, ebitda_margin=-0.05)]
    total = roll_up_segments(segments)
    assert total["net_sales"] == pytest.approx(1e308)
    assert total["adjusted_ebitda"] == pytest.approx(2.5e306)
    assert total["ebitda_margin"] == pytest.approx(0.025)


def test_segment_rollup_retains_small_amounts_when_gains_and_losses_cancel():
    margins = [1e16, 0.125, -1e16, 0.75] * 2
    segments = [Segment(name=f"Synthetic {i}", net_sales=1, ebitda_margin=margin)
                for i, margin in enumerate(margins)]
    total = roll_up_segments(segments)
    assert total["adjusted_ebitda"] == 1.75
    assert total["ebitda_margin"] == 0.21875


def test_segment_rollup_refuses_an_overflowing_derived_margin():
    sales = (1.5176469844453527e-05, 2.3345608348301634e-07)
    segments = [Segment(name=f"Synthetic {i}", net_sales=amount, ebitda_margin=float_info.max)
                for i, amount in enumerate(sales)]
    with pytest.raises(ValueError, match="ebitda_margin must be finite"):
        roll_up_segments(segments)
