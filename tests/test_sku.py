import pytest
from pydantic import ValidationError

from pyfpa.analysis.sku import Sku, pareto_breakpoint, sku_profitability


def _skus():
    return [
        Sku(name="A", units=1000, price=100, unit_cost=40),   # rev 100k, gp 60k, m .6
        Sku(name="B", units=500, price=200, unit_cost=120),   # rev 100k, gp 40k, m .4
        Sku(name="C", units=2000, price=20, unit_cost=15),    # rev 40k,  gp 10k, m .25
    ]


def test_sku_profitability_columns_and_sort():
    df = sku_profitability(_skus())
    assert list(df.columns) == [
        "units", "revenue", "cogs", "gross_profit", "gross_margin",
        "revenue_share", "cumulative_revenue_pct",
    ]
    # Sorted by revenue, with the input order retained for the tied A and B.
    assert df.index.tolist() == ["A", "B", "C"]
    assert round(df.loc["A", "revenue"], 2) == 100000.0
    assert round(df.loc["A", "gross_profit"], 2) == 60000.0
    assert round(df.loc["A", "gross_margin"], 4) == 0.6
    assert round(df.loc["C", "gross_margin"], 4) == 0.25


def test_sku_pareto_cumulative():
    df = sku_profitability(_skus())
    # total rev 240k; shares A .4167 B .4167 C .1667
    assert round(df.loc["A", "revenue_share"], 4) == 0.4167
    # cumulative: A .4167, A+B .8333, +C 1.0
    assert round(df.loc["B", "cumulative_revenue_pct"], 4) == 0.8333
    assert round(df["cumulative_revenue_pct"].iloc[-1], 4) == 1.0


def test_profitability_keeps_input_order_with_many_tied_revenues():
    skus = [Sku(name=f"Synthetic {i}", units=1, price=i % 3, unit_cost=i % 7)
            for i in range(30)]
    frame = sku_profitability(skus)
    assert frame.index.tolist() == [sku.name for sku in sorted(skus, key=lambda sku: -sku.price)]


def test_pareto_breakpoint():
    df = sku_profitability(_skus())
    # 2 SKUs (A,B) reach >=80% of revenue
    assert pareto_breakpoint(df, threshold=0.8) == 2


def test_sku_rejects_negative():
    with pytest.raises(ValidationError):
        Sku(name="X", units=-1, price=10, unit_cost=5)


def test_empty_skus_returns_empty_frame():
    df = sku_profitability([])
    assert len(df) == 0


def test_revenue_pareto_does_not_follow_profit_ranking():
    frame = sku_profitability([
        Sku(name="High margin", units=1, price=20, unit_cost=0),
        Sku(name="High revenue", units=1, price=100, unit_cost=95),
    ])
    assert frame.index[0] == "High revenue"
    assert pareto_breakpoint(frame, threshold=0.8) == 1


def test_pareto_breakpoint_counts_every_sku_when_the_threshold_is_never_reached():
    df = sku_profitability(_skus())
    assert pareto_breakpoint(df, threshold=1.5) == len(df)  # nosec B101: pytest outcome assertion


@pytest.mark.parametrize("field", ["units", "price", "unit_cost"])
@pytest.mark.parametrize("value", [float("inf"), float("-inf"), float("nan")])
def test_sku_requires_finite_assumptions(field, value):
    values = {"name": "Synthetic", "units": 1.0, "price": 10.0, "unit_cost": 5.0}
    values[field] = value
    with pytest.raises(ValueError):
        Sku.model_validate(values)


@pytest.mark.parametrize("units, price, cost, column", [
    (1e200, 1e200, 1.0, "revenue"),
    (1e200, 1.0, 1e200, "cogs"),
    (1.0, 1e-308, 1e308, "gross_margin"),
])
def test_sku_refuses_finite_input_overflow(units, price, cost, column):
    with pytest.raises(ValueError, match=column + ".*finite"):
        sku_profitability([Sku(name="Synthetic", units=units, price=price, unit_cost=cost)])


def test_sku_refuses_finite_row_total_overflow():
    skus = [Sku(name=name, units=1, price=1e308, unit_cost=0) for name in ("A", "B")]
    with pytest.raises(ValueError, match="total revenue.*finite"):
        sku_profitability(skus)


def test_sku_large_finite_revenue_keeps_pareto_shares():
    frame = sku_profitability([Sku(name="A", units=1, price=5e307, unit_cost=0),
                               Sku(name="B", units=1, price=5e307, unit_cost=0)])
    assert frame["revenue"].tolist() == [5e307, 5e307]
    assert frame["revenue_share"].tolist() == [0.5, 0.5]
    assert frame["cumulative_revenue_pct"].tolist() == [0.5, 1.0]
    assert pareto_breakpoint(frame) == 2
