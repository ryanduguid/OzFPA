import pandas as pd
import pytest

from pyfpa.analysis.divestiture import Carveout, divest, net_debt_to_ebitda


def _base_forecast():
    # 12 flat months. Internally consistent with the engine: EBIT = EBITDA - D&A,
    # pretax = EBIT - interest, OCF = net_income + D&A + wc, FCF = OCF - capex.
    # ebitda 30, da 5 => EBIT 25; interest 4 => pretax 21; tax 0 => net 21;
    # OCF = 21 + 5 = 26; FCF = 26 - 3 = 23.
    idx = pd.period_range("2026-01", periods=12, freq="M")
    return pd.DataFrame({
        "revenue": [100.0] * 12,
        "gross_profit": [40.0] * 12,
        "opex": [10.0] * 12,
        "ebitda": [30.0] * 12,
        "da": [5.0] * 12,
        "interest": [4.0] * 12,
        "pretax_income": [21.0] * 12,
        "tax": [0.0] * 12,
        "net_income": [21.0] * 12,
        "wc_cash_impact": [0.0] * 12,
        "operating_cash_flow": [26.0] * 12,
        "capex": [3.0] * 12,
        "principal": [0.0] * 12,
        "free_cash_flow": [23.0] * 12,
        "change_in_cash": [23.0] * 12,
        "ending_cash": [23.0 * (i + 1) for i in range(12)],
    }, index=idx)


def _carveout():
    return Carveout(revenue=20.0, gross_profit=8.0, opex=2.0, da=1.0, capex=0.5)


def test_divest_removes_contribution_after_sale_month():
    base = _base_forecast()
    out = divest(base, _carveout(), sale_month=6, proceeds=0.0, annual_rate=0.0, tax_rate=0.0)
    assert out.iloc[0]["revenue"] == 100.0
    assert out.iloc[6]["revenue"] == 80.0
    assert out.iloc[6]["ebitda"] == 24.0
    assert out.iloc[6]["da"] == 4.0
    assert out.iloc[6]["capex"] == 2.5
    assert base.iloc[6]["revenue"] == 100.0  # input not mutated


def test_divest_retains_sale_month_then_divests():
    # sale_month=6 => months 1..6 (index 0..5) retained, divested from index 6.
    base = _base_forecast()
    out = divest(base, _carveout(), sale_month=6, proceeds=0.0, annual_rate=0.0, tax_rate=0.0)
    assert out.iloc[5]["revenue"] == 100.0   # month 6 still full
    assert out.iloc[6]["revenue"] == 80.0    # month 7 divested


def test_divest_proceeds_cut_interest():
    base = _base_forecast()
    out = divest(base, _carveout(), sale_month=6, proceeds=1200.0, annual_rate=0.10, tax_rate=0.0)
    assert out.iloc[5]["interest"] == 4.0
    assert out.iloc[6]["interest"] == pytest.approx(0.0)


def test_divest_cascades_cash_lines_with_tax():
    base = _base_forecast()
    out = divest(base, _carveout(), sale_month=6, proceeds=0.0, annual_rate=0.0, tax_rate=0.25)
    row = out.iloc[6]
    # post-sale: gross 32, opex 8 => ebitda 24; da 4 => EBIT 20; interest 4 => pretax 16
    assert row["ebitda"] == 24.0
    assert row["da"] == 4.0
    assert row["pretax_income"] == 16.0
    assert row["tax"] == pytest.approx(4.0)         # 16 * 0.25
    assert row["net_income"] == pytest.approx(12.0)
    # OCF = net 12 + da 4 + wc 0 = 16; FCF = 16 - capex 2.5 = 13.5
    assert row["operating_cash_flow"] == pytest.approx(16.0)
    assert row["free_cash_flow"] == pytest.approx(13.5)
    assert row["change_in_cash"] == pytest.approx(13.5)
    # ending_cash rebuilt from cumulative change_in_cash (opening 0):
    # months 1-6 add 23 each => 138 at index 5; index 6 adds 13.5 => 151.5
    assert out.iloc[5]["ending_cash"] == pytest.approx(138.0)
    assert out.iloc[6]["ending_cash"] == pytest.approx(151.5)
    assert base.iloc[6]["net_income"] == 21.0  # input untouched


def test_divest_reduces_fcf_when_unit_is_cash_generative():
    # Selling a profitable, lightly-levered unit should LOWER total FCF
    # (you give up its cash) even after the interest saved on debt paydown.
    base = _base_forecast()
    held = float(base["free_cash_flow"].sum())
    sold = float(
        divest(base, _carveout(), sale_month=0, proceeds=100.0,
               annual_rate=0.08, tax_rate=0.25)["free_cash_flow"].sum()
    )
    assert sold < held


def test_net_debt_to_ebitda():
    base = _base_forecast()
    lev = net_debt_to_ebitda(base, debt_balance=360.0, cash=0.0)
    assert lev == pytest.approx(360.0 / (30.0 * 12))


def test_net_debt_to_ebitda_zero_ebitda_is_inf():
    base = _base_forecast()
    base["ebitda"] = 0.0
    assert net_debt_to_ebitda(base, debt_balance=100.0) == float("inf")


@pytest.mark.parametrize("sale_month", [-1, 13])
def test_sale_must_be_within_forecast(sale_month):
    with pytest.raises(ValueError, match="horizon"):
        divest(_base_forecast(), _carveout(), sale_month=sale_month, proceeds=0, annual_rate=0, tax_rate=0)


def test_leverage_annualises_short_and_long_forecasts():
    for months in (6, 24):
        frame = pd.DataFrame({"ebitda": [30.0] * months})
        assert net_debt_to_ebitda(frame, debt_balance=360) == pytest.approx(1)


def test_divest_removes_sold_units_cogs_when_column_present():
    # Kernel forecasts carry cogs; the sold unit's cogs is revenue less gross
    # profit (20 - 8 = 12), so revenue - cogs must still equal gross_profit.
    base = _base_forecast().assign(cogs=60.0)
    out = divest(base, _carveout(), sale_month=6, proceeds=0.0,
                 annual_rate=0.0, tax_rate=0.0)
    assert (out["cogs"].iloc[:6] == 60.0).all()
    assert (out["cogs"].iloc[6:] == 48.0).all()
    identity = out["revenue"] - out["cogs"] - out["gross_profit"]
    assert identity.abs().max() == pytest.approx(0.0)
    assert (base["cogs"] == 60.0).all()


@pytest.mark.parametrize("values,debt", [
    ([1e307] * 12, 1.2e308),
    ([1e307] * 24, 1.2e308),
    ([1e308, 1e-308, -1e308], 4e-308),
    ([2**62, 2**62], float(12 * 2**62)),
    ([5e-324, 0.0], 3e-323),
])
def test_leverage_preserves_representable_annualisation(values, debt):
    frame = pd.DataFrame({"ebitda": values})
    assert net_debt_to_ebitda(frame, debt_balance=debt) == pytest.approx(1.0)


@pytest.mark.parametrize("values,debt,cash,term", [
    ([1e308], 1e308, 0.0, "annualized EBITDA"),
    ([1e-308], 1e308, 0.0, "leverage"),
    ([1.0] * 12, 1e308, -1e308, "net debt"),
    ([5e-324] + [0.0] * 24, 1.0, 0.0, "annualized EBITDA"),
])
def test_leverage_refuses_unsupported_arithmetic(values, debt, cash, term):
    with pytest.raises(ValueError, match=term):
        net_debt_to_ebitda(pd.DataFrame({"ebitda": values}), debt_balance=debt, cash=cash)


@pytest.mark.parametrize("values", [
    [float("nan")], [30.0, float("nan")], [float("inf")],
    [float("-inf")], [float("inf"), float("-inf")], [None],
])
def test_leverage_refuses_missing_or_non_finite_ebitda(values):
    with pytest.raises(ValueError, match="ebitda"):
        net_debt_to_ebitda(pd.DataFrame({"ebitda": values}), debt_balance=360)


@pytest.mark.parametrize("field", ["debt_balance", "cash"])
@pytest.mark.parametrize("value", [float("nan"), float("inf"), float("-inf")])
def test_leverage_refuses_non_finite_scalars(field, value):
    kwargs = {"debt_balance": 360.0, "cash": 0.0}
    kwargs[field] = value
    with pytest.raises(ValueError, match=field):
        net_debt_to_ebitda(_base_forecast(), **kwargs)


@pytest.mark.parametrize("values", [[], [0.0, 0.0], [30.0, -30.0]])
def test_leverage_explicit_zero_and_empty_conventions(values):
    assert net_debt_to_ebitda(pd.DataFrame({"ebitda": values}), debt_balance=100) == float("inf")


def test_leverage_preserves_signed_ebitda():
    assert net_debt_to_ebitda(pd.DataFrame({"ebitda": [-30.0] * 12}), debt_balance=360) == -1


@pytest.mark.parametrize("column", [
    "interest", "wc_cash_impact", "principal", "change_in_cash", "ending_cash", "bad_debts", "cogs",
])
def test_divest_refuses_missing_financial_evidence_without_mutation(column):
    base = _base_forecast().assign(bad_debts=0.0, cogs=60.0)
    base.loc[base.index[0], column] = float("nan")
    before = base.copy(deep=True)
    with pytest.raises(ValueError, match=column):
        divest(base, _carveout(), sale_month=0, proceeds=0, annual_rate=0, tax_rate=0)
    pd.testing.assert_frame_equal(base, before)


@pytest.mark.parametrize("field", ["proceeds", "annual_rate", "tax_rate"])
def test_divest_refuses_non_finite_scalars(field):
    kwargs = {"proceeds": 0.0, "annual_rate": 0.0, "tax_rate": 0.0}
    kwargs[field] = float("nan")
    with pytest.raises(ValueError, match=field):
        divest(_base_forecast(), _carveout(), sale_month=0, **kwargs)


@pytest.mark.parametrize("field", ["revenue", "gross_profit", "opex", "da", "capex"])
def test_carveout_refuses_infinity(field):
    values = {"revenue": 20.0, "gross_profit": 8.0, "opex": 2.0, "da": 1.0, "capex": 0.5}
    values[field] = float("inf")
    with pytest.raises(ValueError):
        Carveout.model_validate(values)


def test_divest_refuses_unsupported_opening_cash_without_mutation():
    base = _base_forecast().iloc[:1].copy()
    base["ending_cash"] = 1e308
    base["change_in_cash"] = -1e308
    before = base.copy(deep=True)
    with pytest.raises(ValueError, match="opening cash"):
        divest(base, _carveout(), sale_month=0, proceeds=0, annual_rate=0, tax_rate=0)
    pd.testing.assert_frame_equal(base, before)


def test_divest_refuses_transformed_cumulative_cash_overflow():
    row = {"revenue": 1e307, "cogs": 9e307, "gross_profit": -8e307,
           "opex": 0.0, "ebitda": -8e307, "da": 0.0, "interest": 0.0,
           "pretax_income": -8e307, "tax": 0.0, "net_income": -8e307,
           "wc_cash_impact": 0.0, "operating_cash_flow": -8e307, "capex": 0.0,
           "principal": 0.0, "free_cash_flow": -8e307, "change_in_cash": -8e307}
    base = pd.DataFrame([row, row], index=pd.period_range("2026-07", periods=2, freq="M"))
    base["ending_cash"] = [-8e307, -1.6e308]
    before = base.copy(deep=True)
    with pytest.raises(ValueError, match="ending_cash"):
        divest(base, Carveout(revenue=1e307, gross_profit=1e307, opex=0),
               sale_month=0, proceeds=0, annual_rate=0, tax_rate=0)
    pd.testing.assert_frame_equal(base, before)


@pytest.mark.parametrize(("movements", "closings"), [
    ([1e16, 1.0, -1e16], [1e16, 1e16, 1.0]),
    ([1e308, 1e308], [0.0, 1e308]),
    ([1e16], [1.0]),
])
def test_divest_keeps_representable_closing_cash(movements, closings):
    frame = pd.DataFrame({"change_in_cash": movements, "ending_cash": closings})
    out = divest(frame, _carveout(), sale_month=len(frame), proceeds=0, annual_rate=0, tax_rate=0)
    assert out["ending_cash"].tolist() == closings


def test_divest_preserves_representable_monthly_interest_savings():
    base = _base_forecast().iloc[:1].copy()
    base["interest"] = 1e308
    result = divest(base, Carveout(revenue=0, gross_profit=0, opex=0),
                    sale_month=0, proceeds=1e308, annual_rate=2, tax_rate=0)
    assert result["interest"].iloc[0] == pytest.approx(8.333333333333333e307)


def test_divest_refuses_unsupported_monthly_interest_savings():
    with pytest.raises(ValueError, match="monthly interest saved"):
        divest(_base_forecast(), _carveout(), sale_month=0,
               proceeds=1e308, annual_rate=100, tax_rate=0)


def test_divest_integer_input_columns_allow_fractional_results():
    base = _base_forecast().iloc[:1].copy()
    base["interest"] = base["interest"].astype("int64")
    base["capex"] = base["capex"].astype("int64")
    before = base.copy(deep=True)
    result = divest(base, _carveout(), sale_month=0, proceeds=120, annual_rate=.12, tax_rate=.25)
    assert result["interest"].iloc[0] == pytest.approx(2.8)
    assert result["capex"].iloc[0] == pytest.approx(2.5)
    pd.testing.assert_frame_equal(base, before)


def test_leverage_preserves_integral_ebitda_residual():
    frame = pd.DataFrame({"ebitda": [2**62 + 1, -(2**62)]})
    assert net_debt_to_ebitda(frame, debt_balance=6) == 1


def test_leverage_preserves_integral_net_debt_residual():
    frame = pd.DataFrame({"ebitda": [1.0] * 12})
    assert net_debt_to_ebitda(frame, debt_balance=2**62 + 12, cash=2**62) == 1


def test_leverage_refuses_nonzero_ratio_underflow():
    frame = pd.DataFrame({"ebitda": [1e307] * 12})
    with pytest.raises(ValueError, match="leverage"):
        net_debt_to_ebitda(frame, debt_balance=1e-308)


def test_divest_refuses_nonzero_interest_savings_underflow():
    with pytest.raises(ValueError, match="monthly interest saved"):
        divest(_base_forecast(), _carveout(), sale_month=0,
               proceeds=5e-324, annual_rate=1, tax_rate=0)


def test_divest_sale_month_zero_with_bad_debts_and_long_horizon():
    base = _base_forecast().assign(bad_debts=2.0)
    base["ebitda"] = base["gross_profit"] - base["opex"] - base["bad_debts"]
    long_base = pd.concat([base] * 10, ignore_index=True)
    long_base.index = pd.period_range("2026-01", periods=120, freq="M")
    long_base["ending_cash"] = long_base["change_in_cash"].cumsum()

    out = divest(long_base, _carveout(), sale_month=0, proceeds=0.0, annual_rate=0.0, tax_rate=0.25)
    assert len(out) == 120
    assert out.iloc[0]["ebitda"] == pytest.approx(22.0)
    assert out.iloc[-1]["ending_cash"] == pytest.approx(120 * out.iloc[0]["change_in_cash"])
    assert (long_base["revenue"] == 100.0).all()


def test_divest_float32_columns_convert_to_float64():
    base = _base_forecast()
    base["revenue"] = base["revenue"].astype("float32")
    out = divest(base, _carveout(), sale_month=6, proceeds=0.0, annual_rate=0.0, tax_rate=0.0)
    assert out["revenue"].dtype == "float64"
    assert out.iloc[6]["revenue"] == pytest.approx(80.0)
