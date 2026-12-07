# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Unit tests for pyfpa.au.tax_cashflow: Australian cashflow and statutory tax due-date overlay."""

from __future__ import annotations

from datetime import date, timedelta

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
    PaygWithholdingEntry,
    PayrollTaxEntry,
    TaxObligationType,
    build_tax_cashflow_overlay,
    payday_super_deadline,
)
from pyfpa.au.payg_instalments import NotifiedAmount
from pyfpa.au.tax_cashflow import (
    _holiday_applies_to_jurisdiction,
    _roll_payroll_tax_public_holiday,
)


class _LimitedCalendar:
    """Minimal BusinessCalendar with a configurable horizon for fail-closed tests."""

    def __init__(self, coverage_until: date) -> None:
        self._inner = AuBusinessCalendar()
        self._coverage_until = coverage_until

    def add_business_days(self, d: date, n: int) -> date:
        return self._inner.add_business_days(d, n)

    def check_horizon(self, d: date) -> str | None:
        if d > self._coverage_until:
            return f"{d.isoformat()} is beyond the custom calendar horizon"
        return None


def test_au_business_calendar_excludes_weekends_and_any_state_public_holiday() -> None:
    cal = AuBusinessCalendar()
    # Normal weekday
    assert cal.is_business_day(date(2026, 7, 1)) is True
    # Weekend (Saturday and Sunday)
    assert cal.is_business_day(date(2026, 7, 4)) is False
    assert cal.is_business_day(date(2026, 7, 5)) is False
    # National public holiday (Christmas Day)
    assert cal.is_business_day(date(2026, 12, 25)) is False
    # Single-state / territory public holidays count nationally for ATO & Payday Super
    assert cal.is_business_day(date(2026, 8, 3)) is False  # Picnic Day (NT)
    assert cal.is_business_day(date(2026, 10, 5)) is False  # Labour Day (ACT, NSW, SA); King's Birthday (QLD)
    assert cal.is_business_day(date(2026, 11, 3)) is False  # Melbourne Cup (VIC)

    assert cal.add_business_days(date(2026, 7, 1), 0) == date(2026, 7, 1)
    assert cal.add_business_days(date(2026, 7, 1), 7) == date(2026, 7, 10)
    # 5 October 2026 is a state public holiday, so 7 business days after 2 October lands on 14 October.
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
    assert _holiday_applies_to_jurisdiction("King's Birthday (excluding WA and QLD)", "NSW") is True
    assert _holiday_applies_to_jurisdiction("King's Birthday (excluding WA and QLD)", "WA") is False
    assert _holiday_applies_to_jurisdiction("Labour Day (ACT, NSW, SA); King's Birthday (QLD)", "QLD") is True
    assert _holiday_applies_to_jurisdiction("Labour Day (ACT, NSW, SA); King's Birthday (QLD)", "VIC") is False

    # Good Friday 2027-03-26 rolls past weekend and Easter Monday 2027-03-29 to Tuesday 2027-03-30.
    assert _roll_payroll_tax_public_holiday(date(2027, 3, 26), "NSW") == date(2027, 3, 30)
    # 5 October 2026 is a public holiday in NSW (rolls to 6 Oct) but not in VIC (stays 5 Oct).
    assert _roll_payroll_tax_public_holiday(date(2026, 10, 5), "NSW") == date(2026, 10, 6)
    assert _roll_payroll_tax_public_holiday(date(2026, 10, 5), "VIC") == date(2026, 10, 5)


def test_payday_super_deadline_usual_initial_clearing_and_pre_regime() -> None:
    # Usual 7-business-day Payday Super deadline with state public holiday (5 Oct 2026).
    usual = payday_super_deadline(date(2026, 10, 2), clearing_house_business_days=2)
    assert usual.due_date == date(2026, 10, 14)
    assert usual.cash_initiation_date == date(2026, 10, 12)
    assert usual.business_days == 7
    assert usual.receipt_requirement == PAYDAY_SUPER_RECEIPT_REQUIREMENT
    assert usual.expected_receipt_date == date(2026, 10, 14)
    assert usual.statutory_breach_risk is False
    assert usual.as_at == date(2027, 6, 30)
    assert "fund receipt with sufficient allocation information" in usual.source_citation

    # Initial contribution for new employee / new fund: 20 business days after payday.
    initial = payday_super_deadline(
        date(2026, 7, 1),
        kind=PaydaySuperKind.INITIAL_CONTRIBUTION,
        clearing_house_business_days=3,
    )
    assert initial.business_days == PAYDAY_SUPER_INITIAL_BUSINESS_DAYS
    assert initial.due_date == date(2026, 7, 29)
    assert initial.cash_initiation_date == date(2026, 7, 24)
    assert initial.statutory_breach_risk is False

    # Custom calendar with clearing_house_business_days > 0 exercises non-AuBusinessCalendar branch.
    custom = payday_super_deadline(
        date(2026, 7, 1),
        clearing_house_business_days=10,
        calendar=_LimitedCalendar(date(2026, 7, 31)),
    )
    assert custom.cash_initiation_date == date(2026, 7, 1)  # clamped to payday

    # Pre-1-July-2026 payday uses quarterly regime (28 July 2026).
    quarterly = payday_super_deadline(date(2026, 6, 26))
    assert quarterly.due_date == date(2026, 7, 28)
    assert quarterly.business_days == 0
    assert "quarterly regime" in quarterly.source_citation


def test_payday_super_rejected_and_returned_payments_do_not_extend_due_date() -> None:
    payday = date(2026, 7, 1)
    # Unresolved rejection: due_date stays 2026-07-10, breach risk is True.
    unresolved = payday_super_deadline(
        payday,
        rejected_payment=True,
        returned_on=date(2026, 7, 6),
    )
    assert unresolved.due_date == date(2026, 7, 10)
    assert unresolved.expected_receipt_date is None
    assert unresolved.statutory_breach_risk is True

    # Resubmitted on time with 0 clearing days: received 2026-07-10 <= due_date.
    on_time_zero = payday_super_deadline(
        payday,
        rejected_payment=True,
        returned_on=date(2026, 7, 6),
        resubmitted_on=date(2026, 7, 10),
    )
    assert on_time_zero.due_date == date(2026, 7, 10)
    assert on_time_zero.expected_receipt_date == date(2026, 7, 10)
    assert on_time_zero.statutory_breach_risk is False

    # Resubmitted with 2 clearing days: 2026-07-08 + 2 bdays = 2026-07-10 -> on time.
    on_time_clearing = payday_super_deadline(
        payday,
        clearing_house_business_days=2,
        rejected_payment=True,
        returned_on=date(2026, 7, 6),
        resubmitted_on=date(2026, 7, 8),
    )
    assert on_time_clearing.expected_receipt_date == date(2026, 7, 10)
    assert on_time_clearing.statutory_breach_risk is False

    # Resubmitted too late: 2026-07-09 + 2 bdays = 2026-07-13 > 2026-07-10 -> breach risk True.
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
            calendar=_LimitedCalendar(date(2026, 7, 20)),
        )

    with pytest.raises(ValueError, match="beyond the custom calendar horizon"):
        payday_super_deadline(
            date(2026, 7, 1),
            clearing_house_business_days=2,
            rejected_payment=True,
            resubmitted_on=date(2026, 7, 10),
            calendar=_LimitedCalendar(date(2026, 7, 10)),
        )

    with pytest.raises(ValueError, match="verified only to 2027-06-30"):
        payday_super_deadline(date(2027, 7, 1))


def test_build_tax_cashflow_overlay_combines_all_statutory_obligations() -> None:
    months = pd.period_range("2026-07", "2027-06", freq="M")
    operating_cf = pd.Series([100_000.0] * 12, index=months)
    net_gst = pd.Series([5_000.0] * 12, index=months)
    instalment_income = pd.Series([80_000.0] * 12, index=months)

    overlay = build_tax_cashflow_overlay(
        operating_cf,
        opening_cash=250_000.0,
        bas_net_gst=net_gst,
        gst_assumptions=GstAssumptions(bas_cycle=BasCycle.QUARTERLY),
        payg_withholding=[
            # Small deferred BAS payer (quarterly BAS due 28 Oct 2026)
            PaygWithholdingEntry(date(2026, 7, 15), 2_000.0, withholder="small", deferred_bas_payer=True),
            # Small non-deferred (21 Oct 2026)
            PaygWithholdingEntry(date(2026, 7, 16), 1_500.0, withholder="small", deferred_bas_payer=False),
            # Medium deferred on quarter-end month (Sep -> 28 Oct 2026)
            PaygWithholdingEntry(date(2026, 9, 15), 3_000.0, withholder="medium", deferred_bas_payer=True),
            # Medium deferred on non-quarter-end month (Aug -> 21 Sep 2026)
            PaygWithholdingEntry(date(2026, 8, 15), 2_500.0, withholder="medium", deferred_bas_payer=True),
            # Medium non-deferred (Jul -> 21 Aug 2026)
            PaygWithholdingEntry(date(2026, 7, 31), 4_000.0, withholder="medium", deferred_bas_payer=False),
        ],
        payg_instalment_income=instalment_income,
        payg_instalment_deferred_bas_payer=True,
        payg_instalment_rate=0.05,
        payday_super=[
            PaydaySuperEntry(date(2026, 7, 1), 1_200.0, clearing_house_business_days=1),
            PaydaySuperEntry(
                date(2026, 7, 15),
                800.0,
                kind=PaydaySuperKind.INITIAL_CONTRIBUTION,
            ),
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
            PayrollTaxEntry(pd.Period("2027-05", freq="M"), 2_000.0, "WA"),  # 7 Jun 2027 is WA Day -> 8 Jun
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

    frame = overlay.obligations_frame()
    assert not frame.empty
    assert frame["source_citation"].str.len().gt(0).all()
    assert frame["source_url"].str.startswith("https://").all()
    assert frame["as_at"].notna().all()

    # Company tax nominal 28 Feb 2027 (Sun), 1 Mar 2027 is Labour Day (WA) -> rolls to Tue 2 Mar 2027.
    company_rows = frame[frame["obligation_type"] == TaxObligationType.COMPANY_TAX.value]
    assert company_rows["nominal_due_date"].tolist() == [date(2027, 2, 28)]
    assert company_rows["due_date"].tolist() == [date(2027, 3, 2)]

    # WA May 2027 payroll tax: 7 June 2027 is WA Day -> rolls to 8 June 2027.
    wa_pt = frame[(frame["obligation_type"] == TaxObligationType.PAYROLL_TAX.value) & (frame["jurisdiction"] == "WA")]
    assert wa_pt["due_date"].tolist() == [date(2027, 6, 8)]

    # Q4 BAS and Q4 PAYG instalment land in July 2027 (outside 2026-07..2027-06) -> unmapped_obligations.
    assert len(overlay.unmapped_obligations) == 2
    assert {item.obligation_type for item in overlay.unmapped_obligations} == {
        TaxObligationType.BAS_GST,
        TaxObligationType.PAYG_INSTALMENT,
    }

    # Cashflow table accounting identities hold across all 12 periods.
    periods = overlay.periods
    assert list(periods.index) == list(months)
    assert periods["fy_label"].unique().tolist() == ["FY2027"]
    assert periods["fy_quarter"].iloc[0] == "Q1 FY2027"
    assert (periods["net_cashflow_after_tax"] == periods["operating_cashflow"] - periods["total_tax_cashflow"]).all()
    expected_closing = 250_000.0 + periods["net_cashflow_after_tax"].cumsum()
    assert periods["closing_cash"].tolist() == pytest.approx(expected_closing.tolist())


def test_payg_instalment_non_deferred_and_late_notified_nominal_dates() -> None:
    months = pd.period_range("2026-07", "2026-12", freq="M")
    operating_cf = pd.Series([10_000.0] * 6, index=months)
    income = pd.Series([20_000.0] * 6, index=months)

    # Non-deferred rate basis
    non_def = build_tax_cashflow_overlay(
        operating_cf,
        payg_instalment_income=income,
        payg_instalment_deferred_bas_payer=False,
        payg_instalment_rate=0.04,
    )
    assert [o.nominal_due_date for o in non_def.obligations] == [date(2026, 10, 21), date(2027, 1, 21)]

    # Notified amount basis with late notice on Q1 (notified 5 Oct 2026 -> +21 days = 26 Oct 2026)
    notified = build_tax_cashflow_overlay(
        operating_cf,
        payg_instalment_income=income,
        payg_instalment_deferred_bas_payer=True,
        payg_instalment_notified={
            "2026-09": NotifiedAmount(1_000.0, date(2026, 10, 5)),
            "2026-12": NotifiedAmount(1_200.0, date(2026, 12, 10)),
        },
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

    # Empty operating cashflow
    with pytest.raises(ValueError, match="at least 1 monthly period"):
        build_tax_cashflow_overlay(pd.Series([], index=pd.period_range("2026-07", periods=0, freq="M"), dtype=float))

    # Non-finite opening cash / boolean amount
    with pytest.raises(ValueError, match="finite number"):
        build_tax_cashflow_overlay(operating_cf, opening_cash=float("nan"))
    with pytest.raises(ValueError, match="finite number"):
        build_tax_cashflow_overlay(
            operating_cf,
            payg_withholding=[PaygWithholdingEntry(date(2026, 7, 15), True)],
        )
    with pytest.raises(ValueError, match="must be 0 or more"):
        build_tax_cashflow_overlay(
            operating_cf,
            payday_super=[PaydaySuperEntry(date(2026, 7, 1), -10.0)],
        )

    # Unsupported state for payroll tax & invalid period freq
    with pytest.raises(ValueError, match="unknown jurisdiction"):
        build_tax_cashflow_overlay(
            operating_cf,
            payroll_tax=[PayrollTaxEntry(pd.Period("2026-07", freq="M"), 100.0, "ZZ")],
        )
    with pytest.raises(ValueError, match="monthly pandas.Period"):
        build_tax_cashflow_overlay(
            operating_cf,
            payroll_tax=[PayrollTaxEntry(pd.Period("2026Q3", freq="Q-DEC"), 100.0, "NSW")],
        )

    # Unrecorded company tax year
    with pytest.raises(ValueError, match="no company tax payment date is recorded"):
        build_tax_cashflow_overlay(
            operating_cf,
            company_tax=[CompanyTaxEntry(2030, 1_000.0, CompanyTaxCategory.AGENT_OTHER)],
        )

    # FBT instalment validations
    with pytest.raises(ValueError, match="monthly pandas.Period"):
        build_tax_cashflow_overlay(
            operating_cf,
            fbt_instalments=[FbtInstalmentEntry(pd.Period("2027Q1", freq="Q-JUN"), 500.0)],
        )
    with pytest.raises(ValueError, match="must end a quarter"):
        build_tax_cashflow_overlay(
            operating_cf,
            fbt_instalments=[FbtInstalmentEntry(pd.Period("2026-08", freq="M"), 500.0)],
        )
    with pytest.raises(ValueError, match="cannot apply to a deferred BAS payer"):
        build_tax_cashflow_overlay(
            operating_cf,
            fbt_instalments=[
                FbtInstalmentEntry(
                    pd.Period("2026-12", freq="M"),
                    500.0,
                    deferred_bas_payer=True,
                    channel=LodgmentChannel.AGENT,
                    december_agent_date=True,
                )
            ],
        )
    with pytest.raises(ValueError, match="applies only with the AGENT channel"):
        build_tax_cashflow_overlay(
            operating_cf,
            fbt_instalments=[
                FbtInstalmentEntry(
                    pd.Period("2026-12", freq="M"),
                    500.0,
                    deferred_bas_payer=False,
                    channel=LodgmentChannel.ORIGINAL,
                    december_agent_date=True,
                )
            ],
        )
    with pytest.raises(ValueError, match="lodgment channel applies only"):
        build_tax_cashflow_overlay(
            operating_cf,
            fbt_instalments=[
                FbtInstalmentEntry(
                    pd.Period("2026-09", freq="M"),
                    500.0,
                    deferred_bas_payer=False,
                    channel=LodgmentChannel.ONLINE,
                )
            ],
        )
