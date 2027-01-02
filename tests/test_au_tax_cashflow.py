# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Unit tests for pyfpa.au.tax_cashflow and pyfpa.au.payday_super."""

from __future__ import annotations

from datetime import date, timedelta
from decimal import Decimal, localcontext

import pandas as pd
import pytest

from pyfpa.au import (
    PAYDAY_SUPER_INITIAL_BUSINESS_DAYS,
    PAYDAY_SUPER_RECEIPT_REQUIREMENT,
    AuBusinessCalendar,
    BasCycle,
    CompanyTaxCategory,
    CompanyTaxEntry,
    FbtInstalmentEntry,
    FbtReturnEntry,
    GstAssumptions,
    LodgmentChannel,
    PaydaySuperEntry,
    PaydaySuperKind,
    PaygInstalmentInput,
    PaygWithholdingEntry,
    PayrollTaxEntry,
    TaxObligationType,
    TaxOverlayInputs,
    build_tax_cashflow_overlay,
    payday_super_deadline,
)
from pyfpa.au.payg_instalments import NotifiedAmount
from pyfpa.au.rates import load_company_tax_data
from pyfpa.au.tax_cashflow import (
    _holiday_applies_to_jurisdiction,
    _roll_payroll_tax_public_holiday,
)


class _CustomHolidayCalendar:
    """Custom BusinessCalendar with extra holidays and configurable horizon."""

    def __init__(self, coverage_until: date, extra_holidays: set[date] | None = None) -> None:
        self._inner = AuBusinessCalendar()
        self._coverage_until = coverage_until
        self._extra = extra_holidays or set()

    def add_business_days(self, d: date, n: int) -> date:
        current = d
        remaining = n
        while remaining > 0:
            current += timedelta(days=1)
            if self._inner.is_business_day(current) and current not in self._extra:
                remaining -= 1
        return current

    def check_horizon(self, d: date) -> str | None:
        if d > self._coverage_until:
            return f"{d.isoformat()} is beyond the custom calendar horizon"
        return None


def test_au_business_calendar_excludes_weekends_and_any_state_public_holiday() -> None:
    cal = AuBusinessCalendar()
    assert cal.is_business_day(date(2026, 7, 1)) is True
    assert cal.is_business_day(date(2026, 7, 4)) is False
    assert cal.is_business_day(date(2026, 7, 5)) is False
    assert cal.is_business_day(date(2026, 12, 25)) is False
    assert cal.is_business_day(date(2026, 8, 3)) is False  # Picnic Day (NT)
    assert cal.is_business_day(date(2026, 10, 5)) is False  # Labour Day (ACT, NSW, SA); King's Birthday (QLD)
    assert cal.is_business_day(date(2026, 11, 3)) is True  # Melbourne Cup (VIC): unresolved, so counted for super

    assert cal.add_business_days(date(2026, 7, 1), 0) == date(2026, 7, 1)
    assert cal.add_business_days(date(2026, 7, 1), 7) == date(2026, 7, 10)
    assert cal.add_business_days(date(2026, 10, 2), 7) == date(2026, 10, 14)

    assert cal.subtract_business_days(date(2026, 7, 10), 0) == date(2026, 7, 10)
    assert cal.subtract_business_days(date(2026, 10, 7), 2) == date(2026, 10, 2)

    assert cal.check_horizon(date(2026, 7, 1)) is None
    assert "outside public_holidays.yaml coverage" in (cal.check_horizon(date(2025, 12, 31)) or "")
    assert "outside public_holidays.yaml coverage" in (cal.check_horizon(date(2027, 9, 1)) or "")

    with pytest.raises(ValueError, match="whole number of 0 or more"):
        cal.add_business_days(date(2026, 7, 1), -1)
    with pytest.raises(ValueError, match="whole number of 0 or more"):
        cal.subtract_business_days(date(2026, 7, 1), True)


def test_payroll_tax_holiday_matching_and_roll_forward() -> None:
    assert _holiday_applies_to_jurisdiction("New Year's Day", "NSW") is True
    assert _holiday_applies_to_jurisdiction("Western Australia Day", "WA") is True
    assert _holiday_applies_to_jurisdiction("Western Australia Day", "NSW") is False
    assert _holiday_applies_to_jurisdiction("Reconciliation Day (ACT); Western Australia Day", "ACT") is True
    assert _holiday_applies_to_jurisdiction("Reconciliation Day (ACT); Western Australia Day", "WA") is True
    assert _holiday_applies_to_jurisdiction("Reconciliation Day (ACT); Western Australia Day", "QLD") is False
    assert _holiday_applies_to_jurisdiction("King's Birthday (excluding WA and QLD)", "NSW") is True
    assert _holiday_applies_to_jurisdiction("King's Birthday (excluding WA and QLD)", "WA") is False
    assert _holiday_applies_to_jurisdiction("Labour Day (ACT, NSW, SA); King's Birthday (QLD)", "QLD") is True
    assert _holiday_applies_to_jurisdiction("Labour Day (ACT, NSW, SA); King's Birthday (QLD)", "VIC") is False

    both_weekend = {5, 6}
    # Good Friday 2027-03-26 rolls past weekend and Easter Monday 2027-03-29 to Tuesday 2027-03-30.
    assert _roll_payroll_tax_public_holiday(date(2027, 3, 26), "NSW", both_weekend) == date(2027, 3, 30)
    # 5 October 2026 is a public holiday in NSW (rolls to 6 Oct) but not in VIC (stays 5 Oct).
    assert _roll_payroll_tax_public_holiday(date(2026, 10, 5), "NSW", both_weekend) == date(2026, 10, 6)
    assert _roll_payroll_tax_public_holiday(date(2026, 10, 5), "VIC", both_weekend) == date(2026, 10, 5)
    # Tasmania keeps Saturday monthly due dates (only Sunday moves).
    assert _roll_payroll_tax_public_holiday(date(2026, 11, 7), "TAS", {6}) == date(2026, 11, 7)


def test_payday_super_deadline_usual_initial_custom_calendar_and_pre_regime() -> None:
    usual = payday_super_deadline(date(2026, 10, 2), clearing_house_business_days=2)
    assert usual.due_date == date(2026, 10, 14)
    assert usual.cash_initiation_date == date(2026, 10, 12)
    assert usual.business_days == 7
    assert usual.receipt_requirement == PAYDAY_SUPER_RECEIPT_REQUIREMENT
    assert usual.expected_receipt_date == date(2026, 10, 14)
    assert usual.statutory_breach_risk is False
    assert usual.as_at == date(2027, 6, 30)
    assert "fund receipt with sufficient allocation information" in usual.source_citation

    initial = payday_super_deadline(
        date(2026, 7, 1),
        kind=PaydaySuperKind.INITIAL_CONTRIBUTION,
        clearing_house_business_days=3,
    )
    assert initial.business_days == PAYDAY_SUPER_INITIAL_BUSINESS_DAYS
    assert initial.due_date == date(2026, 7, 29)
    assert initial.cash_initiation_date == date(2026, 7, 24)
    assert initial.statutory_breach_risk is False

    # Custom calendar with extra holiday on Wed 8 July 2026: BOTH due_date and cash_initiation_date
    # must honour the custom holiday consistently (due moves from Fri 10 Jul to Mon 13 Jul, and
    # 3 business days before Mon 13 Jul skips Wed 8 Jul to land on Tue 7 Jul).
    custom_cal = _CustomHolidayCalendar(date(2026, 7, 31), extra_holidays={date(2026, 7, 8)})
    custom = payday_super_deadline(
        date(2026, 7, 1),
        clearing_house_business_days=3,
        calendar=custom_cal,
    )
    assert custom.due_date == date(2026, 7, 13)
    assert custom.cash_initiation_date == date(2026, 7, 7)

    # Clearing house buffer exceeding statutory window clamps cash_initiation_date to payday
    # and flags statutory_breach_risk because expected_receipt_date exceeds due_date.
    clamped = payday_super_deadline(
        date(2026, 7, 1),
        clearing_house_business_days=10,
        calendar=custom_cal,
    )
    assert clamped.cash_initiation_date == date(2026, 7, 1)
    assert clamped.due_date == date(2026, 7, 13)
    assert clamped.expected_receipt_date == date(2026, 7, 16)
    assert clamped.statutory_breach_risk is True

    quarterly = payday_super_deadline(date(2026, 6, 26))
    assert quarterly.due_date == date(2026, 7, 28)
    assert quarterly.business_days == 0
    assert "quarterly regime" in quarterly.source_citation


def test_payday_super_rejected_and_returned_payments_do_not_extend_due_date() -> None:
    payday = date(2026, 7, 1)
    unresolved = payday_super_deadline(
        payday,
        rejected_payment=True,
        returned_on=date(2026, 7, 6),
    )
    assert unresolved.due_date == date(2026, 7, 10)
    assert unresolved.expected_receipt_date is None
    assert unresolved.statutory_breach_risk is True

    on_time_zero = payday_super_deadline(
        payday,
        rejected_payment=True,
        returned_on=date(2026, 7, 6),
        resubmitted_on=date(2026, 7, 10),
    )
    assert on_time_zero.due_date == date(2026, 7, 10)
    assert on_time_zero.expected_receipt_date == date(2026, 7, 10)
    assert on_time_zero.statutory_breach_risk is False

    on_time_clearing = payday_super_deadline(
        payday,
        clearing_house_business_days=2,
        rejected_payment=True,
        returned_on=date(2026, 7, 6),
        resubmitted_on=date(2026, 7, 8),
    )
    assert on_time_clearing.expected_receipt_date == date(2026, 7, 10)
    assert on_time_clearing.statutory_breach_risk is False

    late_resubmit = payday_super_deadline(
        payday,
        clearing_house_business_days=2,
        rejected_payment=True,
        returned_on=date(2026, 7, 8),
        resubmitted_on=date(2026, 7, 9),
    )
    assert late_resubmit.due_date == date(2026, 7, 10)
    assert late_resubmit.expected_receipt_date == date(2026, 7, 13)
    assert late_resubmit.statutory_breach_risk is True


def test_payday_super_deadline_fails_closed_on_invalid_inputs() -> None:
    with pytest.raises(ValueError, match="require rejected_payment=True"):
        payday_super_deadline(date(2026, 7, 1), returned_on=date(2026, 7, 3))

    with pytest.raises(ValueError, match="require rejected_payment=True"):
        payday_super_deadline(date(2026, 7, 1), resubmitted_on=date(2026, 7, 3))

    with pytest.raises(ValueError, match="returned_on cannot precede payday"):
        payday_super_deadline(date(2026, 7, 10), rejected_payment=True, returned_on=date(2026, 7, 9))

    with pytest.raises(ValueError, match="resubmitted_on cannot precede returned_on or payday"):
        payday_super_deadline(
            date(2026, 7, 1),
            rejected_payment=True,
            returned_on=date(2026, 7, 6),
            resubmitted_on=date(2026, 7, 5),
        )

    with pytest.raises(ValueError, match="applies only from 1 July 2026"):
        payday_super_deadline(date(2026, 6, 26), kind=PaydaySuperKind.INITIAL_CONTRIBUTION)

    with pytest.raises(ValueError, match="beyond the custom calendar horizon"):
        payday_super_deadline(
            date(2026, 7, 1),
            kind=PaydaySuperKind.INITIAL_CONTRIBUTION,
            calendar=_CustomHolidayCalendar(date(2026, 7, 20)),
        )

    with pytest.raises(ValueError, match="beyond the custom calendar horizon"):
        payday_super_deadline(
            date(2026, 7, 1),
            clearing_house_business_days=2,
            rejected_payment=True,
            resubmitted_on=date(2026, 7, 10),
            calendar=_CustomHolidayCalendar(date(2026, 7, 10)),
        )

    with pytest.raises(ValueError, match="verified only to 2027-06-30"):
        payday_super_deadline(date(2027, 7, 1))


def test_payg_withholding_nominal_and_rolled_dates_across_withholder_categories() -> None:
    months = pd.period_range("2026-07", "2027-03", freq="M")
    operating_cf = pd.Series([10_000.0] * 9, index=months)

    # Small deferred (Dec Qtr -> nominal Sun 28 Feb 2027, WA Labour Day Mon 1 Mar -> rolls to Tue 2 Mar 2027),
    # small non-deferred (Dec Qtr -> 21 Jan 2027),
    # medium deferred quarter-end (Dec -> nominal 28 Feb 2027, rolls to 2 Mar 2027),
    # medium deferred non-quarter-end (Oct -> nominal Sat 21 Nov 2026, rolls to Mon 23 Nov 2026),
    # medium non-deferred (Oct -> nominal Sat 21 Nov 2026, rolls to Mon 23 Nov 2026).
    overlay = build_tax_cashflow_overlay(
        operating_cf,
        TaxOverlayInputs(
            payg_withholding=[
                PaygWithholdingEntry(date(2026, 10, 15), Decimal("100.00"), withholder="small", deferred_bas_payer=True),
                PaygWithholdingEntry(date(2026, 10, 16), Decimal("200.00"), withholder="small", deferred_bas_payer=False),
                PaygWithholdingEntry(date(2026, 12, 15), Decimal("300.00"), withholder="medium", deferred_bas_payer=True),
                PaygWithholdingEntry(date(2026, 10, 17), Decimal("400.00"), withholder="medium", deferred_bas_payer=True),
                PaygWithholdingEntry(date(2026, 10, 18), Decimal("500.00"), withholder="medium", deferred_bas_payer=False),
            ]
        ),
    )
    by_label = {item.period_label: (item.nominal_due_date, item.due_date) for item in overlay.obligations}
    assert by_label["2026-10-15"] == (date(2027, 2, 28), date(2027, 3, 2))
    assert by_label["2026-10-16"] == (date(2027, 1, 21), date(2027, 1, 21))
    assert by_label["2026-12-15"] == (date(2027, 2, 28), date(2027, 3, 2))
    assert by_label["2026-10-17"] == (date(2026, 11, 21), date(2026, 11, 23))
    assert by_label["2026-10-18"] == (date(2026, 11, 21), date(2026, 11, 23))

    # Large withholders are refused fail-closed.
    with pytest.raises(ValueError, match="large withholders"):
        build_tax_cashflow_overlay(
            operating_cf,
            TaxOverlayInputs(
                payg_withholding=[PaygWithholdingEntry(date(2026, 10, 15), Decimal("100.00"), withholder="large")]
            ),
        )


def test_monetary_precision_exact_decimal_cents() -> None:
    months = pd.period_range("2026-07", "2026-07", freq="M")
    operating_cf = pd.Series([1.00], index=months)
    overlay = build_tax_cashflow_overlay(
        operating_cf,
        TaxOverlayInputs(
            payday_super=[
                PaydaySuperEntry(date(2026, 7, 1), 0.10),
                PaydaySuperEntry(date(2026, 7, 2), 0.20),
            ]
        ),
        opening_cash=Decimal("10.00"),
    )
    assert overlay.periods.loc[pd.Period("2026-07", freq="M"), "payday_super"] == Decimal("0.30")
    assert overlay.periods.loc[pd.Period("2026-07", freq="M"), "total_tax_cashflow"] == Decimal("0.30")
    assert overlay.periods.loc[pd.Period("2026-07", freq="M"), "net_cashflow_after_tax"] == Decimal("0.70")
    assert overlay.periods.loc[pd.Period("2026-07", freq="M"), "closing_cash"] == Decimal("10.70")
    assert [item.amount for item in overlay.obligations] == [Decimal("0.10"), Decimal("0.20")]

    # Large Decimal operating cashflow (> 2^53) preserves fractional cents end-to-end without float truncation.
    large_op_cf = pd.Series([Decimal("9007199254740992.01")], index=months, dtype=object)
    large_overlay = build_tax_cashflow_overlay(
        large_op_cf,
        TaxOverlayInputs(payday_super=[PaydaySuperEntry(date(2026, 7, 1), Decimal("0.01"))]),
        opening_cash=Decimal("0.00"),
    )
    jul = pd.Period("2026-07", freq="M")
    assert large_overlay.periods.loc[jul, "operating_cashflow"] == Decimal("9007199254740992.01")
    assert large_overlay.periods.loc[jul, "net_cashflow_after_tax"] == Decimal("9007199254740992.00")
    assert large_overlay.periods.loc[jul, "closing_cash"] == Decimal("9007199254740992.00")


def test_build_tax_cashflow_overlay_combines_all_statutory_obligations() -> None:
    months = pd.period_range("2026-07", "2027-06", freq="M")
    operating_cf = pd.Series([100_000.0] * 12, index=months)
    net_gst = pd.Series([5_000.0] * 12, index=months)
    instalment_income = pd.Series([80_000.0] * 12, index=months)

    inputs = TaxOverlayInputs(
        bas_net_gst=net_gst,
        gst_assumptions=GstAssumptions(bas_cycle=BasCycle.QUARTERLY),
        payg_withholding=[
            PaygWithholdingEntry(date(2026, 7, 15), 2_000.0, withholder="small", deferred_bas_payer=True),
            PaygWithholdingEntry(date(2026, 7, 16), 1_500.0, withholder="small", deferred_bas_payer=False),
            PaygWithholdingEntry(date(2026, 9, 15), 3_000.0, withholder="medium", deferred_bas_payer=True),
            PaygWithholdingEntry(date(2026, 8, 15), 2_500.0, withholder="medium", deferred_bas_payer=True),
            PaygWithholdingEntry(date(2026, 7, 31), 4_000.0, withholder="medium", deferred_bas_payer=False),
        ],
        payg_instalments=PaygInstalmentInput(
            instalment_income=instalment_income,
            deferred_bas_payer=True,
            rate=0.05,
        ),
        payday_super=[
            PaydaySuperEntry(date(2026, 7, 1), 1_200.0, clearing_house_business_days=1),
            PaydaySuperEntry(date(2026, 7, 15), 800.0, kind=PaydaySuperKind.INITIAL_CONTRIBUTION),
            PaydaySuperEntry(
                date(2026, 10, 2),
                1_000.0,
                rejected_payment=True,
                returned_on=date(2026, 10, 8),
                resubmitted_on=date(2026, 10, 12),
            ),
        ],
        payroll_tax=[
            PayrollTaxEntry(pd.Period("2026-07", freq="M"), 3_500.0, "NSW"),
            PayrollTaxEntry(pd.Period("2027-05", freq="M"), 2_000.0, "WA"),
            PayrollTaxEntry(pd.Period("2027-05", freq="M"), 1_800.0, "QLD"),
            PayrollTaxEntry(pd.Period("2026-10", freq="M"), 1_100.0, "TAS"),
            PayrollTaxEntry(pd.Period("2027-06", freq="M"), 900.0, "TAS"),
        ],
        company_tax=[
            CompanyTaxEntry(2026, 45_000.0, CompanyTaxCategory.SELF_PREPARING_OTHER),
        ],
        fbt_returns=[
            FbtReturnEntry(2027, 6_000.0, LodgmentChannel.ORIGINAL),
            FbtReturnEntry(2027, -1_000.0, LodgmentChannel.AGENT),
        ],
        fbt_instalments=[
            FbtInstalmentEntry(pd.Period("2026-09", freq="M"), 1_500.0, deferred_bas_payer=True),
            FbtInstalmentEntry(
                pd.Period("2026-12", freq="M"),
                1_500.0,
                deferred_bas_payer=False,
                channel=LodgmentChannel.AGENT,
                december_agent_date=True,
            ),
        ],
    )
    overlay = build_tax_cashflow_overlay(operating_cf, inputs, opening_cash=250_000.0)

    frame = overlay.obligations_frame()
    assert not frame.empty
    assert frame["source_citation"].str.len().gt(0).all()
    assert frame["source_url"].str.startswith("https://").all()
    assert frame["as_at"].notna().all()

    company_rows = frame[frame["obligation_type"] == TaxObligationType.COMPANY_TAX.value]
    assert company_rows["nominal_due_date"].tolist() == [date(2027, 2, 28)]
    assert company_rows["due_date"].tolist() == [date(2027, 3, 2)]
    assert company_rows["as_at"].tolist() == [load_company_tax_data()["reviewed_until"]]
    assert "ITAA 1997" in company_rows["source_citation"].iloc[0] or "Income Tax Assessment Act 1997 s 5-5" in company_rows["source_citation"].iloc[0]

    wa_pt = frame[(frame["obligation_type"] == TaxObligationType.PAYROLL_TAX.value) & (frame["jurisdiction"] == "WA")]
    assert wa_pt["due_date"].tolist() == [date(2027, 6, 8)]
    assert "Pay-roll Tax Assessment Act 2002 (WA) s 26" in wa_pt["source_citation"].iloc[0]

    # WA Day (7 June 2027) is WA-only: QLD May 2027 payroll tax stays on 7 June 2027.
    qld_pt = frame[(frame["obligation_type"] == TaxObligationType.PAYROLL_TAX.value) & (frame["jurisdiction"] == "QLD")]
    assert qld_pt["due_date"].tolist() == [date(2027, 6, 7)]

    # Tasmania keeps Saturday monthly due dates (2026-10 -> Saturday 7 Nov 2026).
    tas_oct = frame[
        (frame["obligation_type"] == TaxObligationType.PAYROLL_TAX.value)
        & (frame["jurisdiction"] == "TAS")
        & (frame["period_label"] == "2026-10")
    ]
    assert tas_oct["due_date"].tolist() == [date(2026, 11, 7)]
    assert "Acts Interpretation Act 1931 (Tas) s 29(3)" in tas_oct["source_citation"].iloc[0]

    assert len(overlay.unmapped_obligations) == 3
    assert {item.obligation_type for item in overlay.unmapped_obligations} == {
        TaxObligationType.BAS_GST,
        TaxObligationType.PAYG_INSTALMENT,
        TaxObligationType.PAYROLL_TAX,
    }

    periods = overlay.periods
    assert list(periods.index) == list(months)
    assert periods["fy_label"].unique().tolist() == ["FY2027"]
    assert periods["fy_quarter"].iloc[0] == "Q1 FY2027"
    running = Decimal("250000.00")
    for month in months:
        op = periods.loc[month, "operating_cashflow"]
        tax = periods.loc[month, "total_tax_cashflow"]
        net = periods.loc[month, "net_cashflow_after_tax"]
        assert net == op - tax
        running += net
        assert periods.loc[month, "closing_cash"] == running


@pytest.mark.parametrize(("dtype", "expected"), [("float32", "111.00"), ("float64", "111.01")])
def test_instalment_cents_follow_the_schedule_amount(dtype: str, expected: str) -> None:
    income = pd.Series([111.005, 0.0, 0.0], index=pd.period_range("2026-07", periods=3, freq="M"))
    rate = pd.Series([1.0], dtype=dtype).iloc[0]
    inputs = TaxOverlayInputs(payg_instalments=PaygInstalmentInput(income, rate=rate))
    overlay = build_tax_cashflow_overlay(income, inputs)
    assert overlay.obligations[0].amount == Decimal(expected)


def test_payg_instalment_non_deferred_and_late_notified_nominal_dates() -> None:
    months = pd.period_range("2026-07", "2026-12", freq="M")
    operating_cf = pd.Series([10_000.0] * 6, index=months)
    income = pd.Series([20_000.0] * 6, index=months)

    non_def = build_tax_cashflow_overlay(
        operating_cf,
        TaxOverlayInputs(
            payg_instalments=PaygInstalmentInput(
                instalment_income=income,
                deferred_bas_payer=False,
                rate=0.04,
            )
        ),
    )
    assert [o.nominal_due_date for o in non_def.obligations] == [date(2026, 10, 21), date(2027, 1, 21)]

    notified = build_tax_cashflow_overlay(
        operating_cf,
        TaxOverlayInputs(
            payg_instalments=PaygInstalmentInput(
                instalment_income=income,
                deferred_bas_payer=True,
                notified_amounts={
                    "2026-09": NotifiedAmount(1_000.0, date(2026, 10, 5)),
                    "2026-12": NotifiedAmount(1_200.0, date(2026, 12, 10)),
                },
            )
        ),
    )
    assert [o.nominal_due_date for o in notified.obligations] == [
        date(2026, 10, 5) + timedelta(days=21),
        date(2027, 2, 28),
    ]


def test_build_tax_cashflow_overlay_empty_obligations_and_fail_closed_refusals() -> None:
    months = pd.period_range("2026-07", "2026-09", freq="M")
    operating_cf = pd.Series([5_000.0] * 3, index=months)

    empty_overlay = build_tax_cashflow_overlay(operating_cf)
    assert empty_overlay.obligations == ()
    assert empty_overlay.unmapped_obligations == ()
    assert empty_overlay.obligations_frame().empty

    with pytest.raises(ValueError, match="at least 1 monthly period"):
        build_tax_cashflow_overlay(pd.Series([], index=pd.period_range("2026-07", periods=0, freq="M"), dtype=float))

    with pytest.raises(ValueError, match="finite number"):
        build_tax_cashflow_overlay(operating_cf, opening_cash=float("nan"))
    with pytest.raises(ValueError, match="finite number"):
        build_tax_cashflow_overlay(operating_cf, opening_cash=Decimal("NaN"))
    with pytest.raises(ValueError, match="finite number"):
        build_tax_cashflow_overlay(
            operating_cf,
            TaxOverlayInputs(payg_withholding=[PaygWithholdingEntry(date(2026, 7, 15), True)]),
        )
    with pytest.raises(ValueError, match="must be 0 or more"):
        build_tax_cashflow_overlay(
            operating_cf,
            TaxOverlayInputs(payday_super=[PaydaySuperEntry(date(2026, 7, 1), -10.0)]),
        )

    with pytest.raises(ValueError, match="unknown jurisdiction"):
        build_tax_cashflow_overlay(
            operating_cf,
            TaxOverlayInputs(payroll_tax=[PayrollTaxEntry(pd.Period("2026-07", freq="M"), 100.0, "ZZ")]),
        )
    with pytest.raises(ValueError, match="monthly pandas.Period"):
        build_tax_cashflow_overlay(
            operating_cf,
            TaxOverlayInputs(payroll_tax=[PayrollTaxEntry(pd.Period("2026Q3", freq="Q-DEC"), 100.0, "NSW")]),
        )

    with pytest.raises(ValueError, match="no company tax payment date is recorded"):
        build_tax_cashflow_overlay(
            operating_cf,
            TaxOverlayInputs(company_tax=[CompanyTaxEntry(2030, 1_000.0, CompanyTaxCategory.AGENT_OTHER)]),
        )

    with pytest.raises(ValueError, match="monthly pandas.Period"):
        build_tax_cashflow_overlay(
            operating_cf,
            TaxOverlayInputs(fbt_instalments=[FbtInstalmentEntry(pd.Period("2027Q1", freq="Q-JUN"), 500.0)]),
        )
    with pytest.raises(ValueError, match="must end a quarter"):
        build_tax_cashflow_overlay(
            operating_cf,
            TaxOverlayInputs(fbt_instalments=[FbtInstalmentEntry(pd.Period("2026-08", freq="M"), 500.0)]),
        )
    with pytest.raises(ValueError, match="cannot apply to a deferred BAS payer"):
        build_tax_cashflow_overlay(
            operating_cf,
            TaxOverlayInputs(
                fbt_instalments=[
                    FbtInstalmentEntry(
                        pd.Period("2026-12", freq="M"),
                        500.0,
                        deferred_bas_payer=True,
                        channel=LodgmentChannel.AGENT,
                        december_agent_date=True,
                    )
                ]
            ),
        )
    with pytest.raises(ValueError, match="applies only with the AGENT channel"):
        build_tax_cashflow_overlay(
            operating_cf,
            TaxOverlayInputs(
                fbt_instalments=[
                    FbtInstalmentEntry(
                        pd.Period("2026-12", freq="M"),
                        500.0,
                        deferred_bas_payer=False,
                        channel=LodgmentChannel.ORIGINAL,
                        december_agent_date=True,
                    )
                ]
            ),
        )
    with pytest.raises(ValueError, match="lodgment channel applies only"):
        build_tax_cashflow_overlay(
            operating_cf,
            TaxOverlayInputs(
                fbt_instalments=[
                    FbtInstalmentEntry(
                        pd.Period("2026-09", freq="M"),
                        500.0,
                        deferred_bas_payer=False,
                        channel=LodgmentChannel.ONLINE,
                    )
                ]
            ),
        )


@pytest.mark.parametrize("amount", [1e27, Decimal("-1e27")])
def test_overlay_refuses_amounts_past_28_digits_with_value_error(amount: Decimal | float) -> None:
    month = pd.period_range("2026-07", periods=1, freq="M")
    with pytest.raises(ValueError, match="exceeds 28 digits including cents"):
        build_tax_cashflow_overlay(pd.Series([amount], index=month))


def test_overlay_refuses_a_total_past_28_digits_instead_of_rounding_its_cents() -> None:
    months = pd.period_range("2026-07", periods=2, freq="M")
    large = Decimal("90000000000000000000000000.01")
    assert build_tax_cashflow_overlay(pd.Series([large], index=months[:1])).periods["closing_cash"].tolist() == [large]
    with pytest.raises(ValueError, match="exceeds 28 digits including cents"):
        build_tax_cashflow_overlay(pd.Series([large, large], index=months))


def test_overlay_cents_do_not_depend_on_the_callers_decimal_precision() -> None:
    month = pd.period_range("2026-07", periods=1, freq="M")
    with localcontext(prec=9):
        overlay = build_tax_cashflow_overlay(
            pd.Series([Decimal("1234567.89")], index=month), opening_cash=Decimal("9876543.22"),
        )
    assert overlay.periods["closing_cash"].tolist() == [Decimal("11111111.11")]
