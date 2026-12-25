# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

import json
from itertools import combinations
from pathlib import Path
from sys import float_info

import pandas as pd
import pytest

from pyfpa.au.calendar import fy_month_range
from pyfpa.au.payroll import PayrollAssumptions, Role, payroll_forecast
from pyfpa.au.rates import JURISDICTIONS, PayrollTaxEntry, RateEntry

WORKSHEETS = json.loads(
    (Path(__file__).parent / "fixtures" / "payroll_tax_worksheets.json").read_text(encoding="utf-8")
)["results"]


def _team(annual_taxable_wages, jurisdiction, **window):
    # Ten employees keep each salary below the SG cap; 1.12 removes the 12% super.
    return [
        Role(name=f"Role {i}", annual_salary=annual_taxable_wages / 10 / 1.12,
             jurisdiction=jurisdiction, **window)
        for i in range(10)
    ]


def test_single_role_gross_and_super(months):
    roles = [Role(name="Engineer", annual_salary=120000, jurisdiction="NSW")]
    frame = payroll_forecast(roles, months, PayrollAssumptions(payroll_tax_registered=False))
    assert frame.loc[months[0], "gross_wages"] == pytest.approx(10000.0)
    # SG 12% from 1 July 2025
    assert frame.loc[months[0], "super_guarantee"] == pytest.approx(1200.0)


def test_ineligible_contractor_gets_no_super_or_leave(months):
    roles = [Role(name="Contractor", annual_salary=120000, contractor=True, sg_eligible=False)]
    frame = payroll_forecast(roles, months, PayrollAssumptions(payroll_tax_registered=False))
    assert frame["super_guarantee"].sum() == 0.0
    assert frame["leave_provisions"].sum() == 0.0
    assert frame.loc[months[0], "gross_wages"] == pytest.approx(10000.0)


def test_labour_contractor_gets_super_without_leave(months):
    roles = [Role(name="Labour contractor", annual_salary=120000,
                  contractor=True, sg_eligible=True)]
    frame = payroll_forecast(roles, months, PayrollAssumptions(payroll_tax_registered=False))
    assert frame.loc[months[0], "super_guarantee"] == pytest.approx(1200.0)
    assert frame["leave_provisions"].sum() == 0.0
    assert frame.loc[months[0], "total_cash"] == pytest.approx(11400.0)


def test_contractor_requires_established_sg_eligibility():
    with pytest.raises(ValueError, match="sg_eligible"):
        Role(name="Unclassified contractor", annual_salary=120000, contractor=True)


def test_established_employee_exemption_omits_sg_but_keeps_leave(months):
    roles = [Role(name="Exempt employee", annual_salary=12000, sg_eligible=False)]
    frame = payroll_forecast(roles, months, PayrollAssumptions(payroll_tax_registered=False))
    assert frame["super_guarantee"].sum() == 0.0
    assert frame.loc[months[0], "leave_provisions"] == pytest.approx(93.9230769231)


def test_start_month_vacancy(months):
    roles = [
        Role(name="Hire", annual_salary=120000, start_month="2027-01"),
    ]
    frame = payroll_forecast(roles, months, PayrollAssumptions(payroll_tax_registered=False))
    assert frame.loc[pd.Period("2026-12", freq="M"), "gross_wages"] == 0.0
    assert frame.loc[pd.Period("2027-01", freq="M"), "gross_wages"] == pytest.approx(10000.0)


def test_end_month_departure(months):
    roles = [Role(name="Leaver", annual_salary=120000, end_month="2026-09")]
    frame = payroll_forecast(roles, months, PayrollAssumptions(payroll_tax_registered=False))
    assert frame.loc[pd.Period("2026-09", freq="M"), "gross_wages"] == pytest.approx(10000.0)
    assert frame.loc[pd.Period("2026-10", freq="M"), "gross_wages"] == 0.0


def test_below_threshold_pays_no_payroll_tax(months):
    # One modest salary sits under every jurisdiction's monthly threshold slice.
    roles = [Role(name="Solo", annual_salary=60000, jurisdiction="QLD")]
    frame = payroll_forecast(roles, months)
    assert frame["payroll_tax"].sum() == 0.0


@pytest.mark.parametrize(
    "annual_taxable_wages, annual_tax",
    [
        (600000, 0),
        (1500000, 0),
        (1501000, 222.9975),
        (1550000, 11756.25),
        (1600000, 24750),
        (1650000, 38981.25),
        (1700000, 54450),
        (2000000, 69300),
    ],
)
def test_sa_threshold_deduction_and_variable_rate(months, annual_taxable_wages, annual_tax):
    # SA Payroll Tax Act 2009, Schedule 1 clauses 2 and 5: a full-year,
    # ungrouped SA employer. Ten employees keep each salary below the SG cap.
    roles = [
        Role(name=f"Role {i}", annual_salary=annual_taxable_wages / 10 / 1.12,
             jurisdiction="SA")
        for i in range(10)
    ]
    frame = payroll_forecast(roles, months)
    assert frame["payroll_tax"].sum() == pytest.approx(annual_tax, abs=0.01)
    assert frame["payroll_tax"].iloc[0] == pytest.approx(annual_tax / 12, abs=0.01)


@pytest.mark.parametrize(
    ("salary", "super_rate", "threshold", "deduction", "width", "expected"),
    [
        (1.7e308, 0.2, 1.5e308, 6e307, 1e308, 6.48e305),
        (float_info.max, 0.0, float_info.max, 0.0, 4e292, 3.737404607012547e305),
        (1.7e308, 0.2, 0.0, 0.0, 1e308, 1.7e306),
    ],
)
def test_rate_ramp_survives_an_overflowing_annual_run_rate(
    months, salary, super_rate, threshold, deduction, width, expected,
):
    frame = payroll_forecast(
        [Role(name="Planner", annual_salary=salary, jurisdiction="SA")],
        months[:1],
        sg_table=[RateEntry.model_validate({"from": "2026-01-01", "rate": super_rate})],
        payroll_tax_table=[PayrollTaxEntry.model_validate({
            "from": "2026-01-01",
            "jurisdiction": "SA",
            "rate": 0.1,
            "annual_threshold": threshold,
            "annual_deduction": deduction,
            "annual_rate_ramp_width": width,
        })],
    )
    assert frame.iloc[0]["payroll_tax"] == pytest.approx(expected, rel=1e-14)


def test_sa_interstate_payroll_requires_apportionment(months):
    roles = [
        Role(name="Adelaide", annual_salary=1500000, jurisdiction="SA"),
        Role(name="Sydney", annual_salary=1500000, jurisdiction="NSW"),
    ]
    with pytest.raises(ValueError, match="interstate payroll tax .*NSW, SA"):
        payroll_forecast(roles, months)
    # An explicit no-payroll-tax forecast still supplies the other on-costs.
    frame = payroll_forecast(roles, months, PayrollAssumptions(payroll_tax_registered=False))
    assert frame["payroll_tax"].sum() == 0.0
    assert frame["super_guarantee"].sum() > 0.0


@pytest.mark.parametrize("first, second", [("SA", "NSW"), ("NSW", "SA")])
def test_staggered_sa_interstate_payroll_requires_apportionment(months, first, second):
    roles = [
        Role(name="First half", annual_salary=2000000, jurisdiction=first,
             end_month="2026-12"),
        Role(name="Second half", annual_salary=2000000, jurisdiction=second,
             start_month="2027-01"),
    ]
    with pytest.raises(ValueError, match="interstate payroll tax .*NSW, SA"):
        payroll_forecast(roles, months)
    frame = payroll_forecast(roles, months, PayrollAssumptions(payroll_tax_registered=False))
    assert frame["payroll_tax"].sum() == 0.0
    assert frame["gross_wages"].sum() == pytest.approx(2000000)


@pytest.mark.parametrize(
    ("annual_taxable_wages", "annual_tax"),
    [
        (2499996, 0.0),
        (2500000, 0.0),
        (2500008, 0.66),
        (3000000, 41250.0),
        (4500000, 165000.0),
        (7499988, 412499.01),
        (7500000, 412500.0),
        (7500012, 412500.66),
        (99999996, 5499999.78),
    ],
)
def test_nt_threshold_and_deduction_taper(months, annual_taxable_wages, annual_tax):
    # Territory Revenue Office NT 2026-27 full-year ungrouped NT-only employer:
    # $2.5m deduction tapers $1 per $2 above $2.5m (zero at $7.5m+) at 5.5%.
    roles = [
        Role(name=f"Role {i}", annual_salary=annual_taxable_wages / 10 / 1.12, jurisdiction="NT")
        for i in range(10)
    ]
    frame = payroll_forecast(roles, months)
    assert frame["payroll_tax"].sum() == pytest.approx(annual_tax, abs=0.01)
    assert frame["payroll_tax"].iloc[0] == pytest.approx(annual_tax / 12, abs=0.01)


@pytest.mark.parametrize("first, second", [("NT", "NSW"), ("NSW", "NT")])
def test_nt_interstate_and_part_year_boundaries(months, first, second):
    staggered = [
        Role(name="First half", annual_salary=2000000, jurisdiction=first, end_month="2026-12"),
        Role(name="Second half", annual_salary=2000000, jurisdiction=second, start_month="2027-01"),
    ]
    with pytest.raises(ValueError, match="interstate payroll tax .*NSW, NT"):
        payroll_forecast(staggered, months)
    unregistered = payroll_forecast(
        staggered, months, PayrollAssumptions(payroll_tax_registered=False)
    )
    assert unregistered["payroll_tax"].sum() == 0.0
    # Part-year NT wages (Jan to Jun 2027 at $3m annualised run rate = $1.5m actual)
    # apply the annualised monthly taper run rate; part-year reconciliation is not modelled.
    part_year = [
        Role(
            name="Half-year",
            annual_salary=3000000 / 1.12,
            jurisdiction="NT",
            start_month="2027-01",
        )
    ]
    part_frame = payroll_forecast(part_year, months)
    assert part_frame["payroll_tax"].sum() == pytest.approx(20625.0, abs=0.01)


@pytest.mark.parametrize(
    ("threshold", "deduction", "expected"),
    [
        # Annualised 2.04e308 overflows float, but fused excess 0.54e308 stays finite:
        # deduction = 1.5e308 - 0.27e308 = 1.23e308 -> taxable (0.81e308 / 12) * 0.055.
        (1.5e308, None, 3.7125e305),
        # Fused excess also overflows (inf): deduction tapers cleanly to 0 without NaN.
        (0.0, 1e307, (1.7e308 / 12) * 1.2 * 0.055),
    ],
)
def test_nt_deduction_taper_survives_overflowing_annual_run_rate(
    months, threshold, deduction, expected
):
    entry = {
        "from": "2026-01-01",
        "jurisdiction": "NT",
        "rate": 0.055,
        "annual_threshold": threshold,
        "deduction_taper_rate": 0.5,
    }
    if deduction is not None:
        entry["annual_deduction"] = deduction
    frame = payroll_forecast(
        [Role(name="Planner", annual_salary=1.7e308, jurisdiction="NT")],
        months[:1],
        sg_table=[RateEntry.model_validate({"from": "2026-01-01", "rate": 0.2})],
        payroll_tax_table=[PayrollTaxEntry.model_validate(entry)],
    )
    assert frame.iloc[0]["payroll_tax"] == pytest.approx(expected, rel=1e-14)


@pytest.mark.parametrize(
    "case", WORKSHEETS, ids=lambda case: f"{case['jurisdiction']}-{case['annual_wages']}"
)
def test_steady_forecast_equals_the_annual_worksheet_to_the_cent(months, case):
    frame = payroll_forecast(_team(case["annual_wages"], case["jurisdiction"]), months)
    assert f"{frame['payroll_tax'].sum():.2f}" == case["total"]


def test_worksheets_cover_every_jurisdiction_and_wage_level():
    assert {(case["jurisdiction"], case["annual_wages"]) for case in WORKSHEETS} == {
        (state, wages)
        for state in JURISDICTIONS
        for wages in (1_100_000, 1_600_000, 4_000_000, 6_000_000, 8_000_000, 11_000_000)
    }


@pytest.mark.parametrize(
    ("jurisdiction", "annual_taxable_wages", "annual_tax"),
    [
        # Vic: full $1m deduction to $3m, then 50 cents less per dollar to $5m.
        ("VIC", 3_000_000, 97_000.00),
        ("VIC", 3_000_012, 97_000.87),
        ("VIC", 5_000_000, 242_500.00),
        # Vic: surcharges of 1% above $10m and 2% above $100m.
        ("VIC", 10_000_000, 485_000.00),
        ("VIC", 101_000_000, 5_818_500.00),
        # Qld: 4.75% up to and including $6.5m, 4.95% on all wages above it.
        ("QLD", 6_500_000, 282_285.71),
        ("QLD", 6_500_012, 294_172.11),
        ("QLD", 10_400_000, 515_800.00),
        # Qld: levy of 0.25% above $10m and another 0.5% above $100m.
        ("QLD", 101_000_000, 5_232_000.00),
        ("WA", 1_200_000, 12_692.31),
        ("WA", 7_500_000, 412_500.00),
        # Tas: 4% from $1.25m to $2m, 6.1% above.
        ("TAS", 1_250_000, 0.00),
        ("TAS", 2_000_000, 30_000.00),
        ("TAS", 2_000_012, 30_000.73),
    ],
)
def test_deduction_and_rate_boundaries(months, jurisdiction, annual_taxable_wages, annual_tax):
    frame = payroll_forecast(_team(annual_taxable_wages, jurisdiction), months)
    assert frame["payroll_tax"].sum() == pytest.approx(annual_tax, abs=0.01)


@pytest.mark.parametrize("pair", list(combinations(JURISDICTIONS, 2)), ids="-".join)
def test_wages_in_two_jurisdictions_are_refused(months, pair):
    first, second = pair
    message = f"interstate payroll tax .*{', '.join(sorted(pair))}.*apportion"
    for roles in (
        _team(3_000_000, first) + _team(3_000_000, second),
        # Moving between jurisdictions part-way through is refused too.
        _team(3_000_000, first, end_month="2026-12") + _team(3_000_000, second, start_month="2027-01"),
    ):
        with pytest.raises(ValueError, match=message):
            payroll_forecast(roles, months)


@pytest.mark.parametrize(
    ("jurisdiction", "fy", "limit", "annual_tax"),
    [
        # ACT Revenue Office: the 6.75% rate stops at $20m from 1 July 2026; the surcharge
        # started above $50m in 2025-26.
        ("ACT", 2027, 20_000_000, 1_231_875.00),
        ("ACT", 2026, 50_000_000, 3_288_000.00),
        # Territory Revenue Office: 6.5% applies to $100m or more from 1 July 2026.
        ("NT", 2027, 99_999_999, 5_499_999.95),
    ],
)
def test_wages_above_an_unmodelled_rate_are_refused(jurisdiction, fy, limit, annual_tax):
    frame = payroll_forecast(_team(limit, jurisdiction), fy_month_range(fy))
    assert frame["payroll_tax"].sum() == pytest.approx(annual_tax, abs=0.01)
    with pytest.raises(ValueError, match=f"{jurisdiction} payroll tax on annual wages above"):
        payroll_forecast(_team(limit + 1, jurisdiction), fy_month_range(fy))


def test_nt_wages_from_100m_are_modelled_before_the_higher_rate_started():
    frame = payroll_forecast(_team(120_000_000, "NT"), fy_month_range(2026))
    assert frame["payroll_tax"].sum() == pytest.approx(6_600_000.00, abs=0.01)


def test_small_interstate_wages_bear_no_tax_up_to_the_lowest_threshold(months):
    # WA's $1m threshold is lower than Queensland's $1.3m.
    frame = payroll_forecast(_team(500_000, "WA") + _team(500_000, "QLD"), months)
    assert frame["payroll_tax"].sum() == 0.0
    with pytest.raises(ValueError, match="QLD, WA pass .1,000,000 a year in 2026-07.*removes payroll"):
        payroll_forecast(_team(500_000, "WA") + _team(500_012, "QLD"), months)


def test_an_unpaid_role_in_another_jurisdiction_is_not_interstate_wages(months):
    roles = _team(4_000_000, "NSW") + [Role(name="Vacancy", annual_salary=0, jurisdiction="VIC")]
    assert payroll_forecast(roles, months)["payroll_tax"].sum() == pytest.approx(152_600.00, abs=0.01)


def test_one_month_above_the_lowest_threshold_refuses_an_interstate_forecast(months):
    small = _team(300_000, "WA") + _team(300_000, "QLD", end_month="2026-09")
    grown = small + _team(2_000_000, "WA", start_month="2027-06")
    assert payroll_forecast(small, months)["payroll_tax"].sum() == 0.0
    with pytest.raises(ValueError, match="in 2027-06"):
        payroll_forecast(grown, months)


@pytest.mark.parametrize(
    ("jurisdiction", "first", "extra", "forecast", "spread_evenly"),
    [
        ("VIC", 2_000_000, 6_000_000, "218,250.00", "242,500.00"),
        ("QLD", 4_000_000, 4_000_000, "262,800.00", "255,142.86"),
    ],
)
def test_uneven_wages_warn_that_the_annual_return_will_differ(
    months, jurisdiction, first, extra, forecast, spread_evenly
):
    roles = _team(first, jurisdiction) + _team(extra, jurisdiction, start_month="2027-01")
    with pytest.warns(UserWarning, match=rf"{jurisdiction} .*FY2027.*{forecast}.*{spread_evenly}"):
        frame = payroll_forecast(roles, months)
    assert f"{frame['payroll_tax'].sum():,.2f}" == forecast


@pytest.mark.filterwarnings("error")
def test_steady_or_linear_wages_do_not_warn(months):
    payroll_forecast(_team(4_000_000, "VIC"), months)
    payroll_forecast(_team(4_000_000, "VIC", start_month="2027-01"), months)
    payroll_forecast(_team(4_000_000, "NSW") + _team(4_000_000, "NSW", start_month="2027-01"), months)


@pytest.mark.filterwarnings("ignore:QLD wages vary")
def test_uneven_wages_do_not_add_up_to_the_annual_worksheet(months):
    # $4m in the first half and $8m a year in the second is $6m of Queensland wages. Each month
    # is taxed at its own annual rate: half of $146,571.43 plus half of $379,028.57.
    roles = _team(4_000_000, "QLD") + _team(4_000_000, "QLD", start_month="2027-01")
    frame = payroll_forecast(roles, months)
    assert frame["payroll_tax"].iloc[0] * 12 == pytest.approx(146_571.43, abs=0.01)
    assert frame["payroll_tax"].iloc[-1] * 12 == pytest.approx(379_028.57, abs=0.01)
    assert frame["payroll_tax"].sum() == pytest.approx(262_800.00, abs=0.01)
    assert frame["payroll_tax"].sum() != pytest.approx(255_142.86, abs=1)


def test_above_threshold_pays_payroll_tax(months):
    # 40 x 150k in NSW: 6m salaries + 12% SG = 6.72m taxable wages incl super,
    # well above threshold.
    roles = [
        Role(name=f"Role {i}", annual_salary=150000, jurisdiction="NSW") for i in range(40)
    ]
    frame = payroll_forecast(roles, months)
    assert frame["payroll_tax"].sum() > 0.0


def test_unregistered_entity_pays_no_payroll_tax(months):
    roles = [
        Role(name=f"Role {i}", annual_salary=150000, jurisdiction="NSW") for i in range(40)
    ]
    frame = payroll_forecast(roles, months, PayrollAssumptions(payroll_tax_registered=False))
    assert frame["payroll_tax"].sum() == 0.0


def test_total_cash_excludes_leave_provisions(months):
    roles = [Role(name="Engineer", annual_salary=120000)]
    frame = payroll_forecast(roles, months, PayrollAssumptions(payroll_tax_registered=False))
    first = months[0]
    assert frame.loc[first, "total_cost"] - frame.loc[first, "total_cash"] == pytest.approx(
        frame.loc[first, "leave_provisions"]
    )
    assert frame.loc[first, "leave_provisions"] > 0


def test_bonus_attracts_super(months):
    base = [Role(name="NoBonus", annual_salary=120000)]
    bonused = [Role(name="Bonus", annual_salary=120000, bonus_pct=0.10)]
    plain = payroll_forecast(base, months, PayrollAssumptions(payroll_tax_registered=False))
    with_bonus = payroll_forecast(
        bonused, months, PayrollAssumptions(payroll_tax_registered=False)
    )
    assert with_bonus.loc[months[0], "bonuses"] == pytest.approx(1000.0)
    assert (
        with_bonus.loc[months[0], "super_guarantee"]
        > plain.loc[months[0], "super_guarantee"]
    )


def test_sg_rate_change_at_fy_boundary():
    # June 2025 (FY2025) to July 2025 (FY2026) crosses the 11.5% -> 12% step
    # on 1 July 2025.
    months = pd.period_range("2025-06", periods=2, freq="M")
    roles = [Role(name="Engineer", annual_salary=120000)]
    frame = payroll_forecast(roles, months, PayrollAssumptions(payroll_tax_registered=False))
    june = frame.loc[pd.Period("2025-06", freq="M"), "super_guarantee"]
    july = frame.loc[pd.Period("2025-07", freq="M"), "super_guarantee"]
    assert june == pytest.approx(10000 * 0.115)
    assert july == pytest.approx(10000 * 0.12)


def test_role_name_must_not_be_blank():
    with pytest.raises(ValueError, match="name must not be empty"):
        Role(name="   ", annual_salary=120000, jurisdiction="NSW")


def test_role_months_may_be_stated_as_none():
    role = Role(name="Engineer", annual_salary=120000, jurisdiction="NSW", start_month=None, end_month=None)
    assert (role.start_month, role.end_month) == (None, None)  # nosec B101: pytest outcome assertion


def test_role_month_that_is_not_a_calendar_month_is_refused():
    with pytest.raises(ValueError, match="month must be YYYY-MM, got '2026-13'"):
        Role(name="Engineer", annual_salary=120000, jurisdiction="NSW", start_month="2026-13")


def test_large_payroll_boundary_escalation_and_window():
    months = pd.period_range("2025-06", periods=14, freq="M")
    roles = [
        Role(
            name=f"Role-{i}",
            annual_salary=120000.0,
            jurisdiction="NSW",
            start_month="2025-07" if i % 2 == 0 else None,
            end_month="2026-05" if i % 3 == 0 else None,
            annual_escalation_rate=0.10 if i % 4 == 0 else 0.0,
            escalation_month=7,
        )
        for i in range(1000)
    ]
    frame = payroll_forecast(roles, months, PayrollAssumptions(payroll_tax_registered=False))
    assert len(frame) == 14
    # 500 odd roles active in 2025-06 at 10,000/month
    assert frame.loc[months[0], "gross_wages"] == pytest.approx(5_000_000.0)
    # 2025-07: all 1000 active; escalated roles start 2025-07 so 0 steps yet
    assert frame.loc[months[1], "gross_wages"] == pytest.approx(10_000_000.0)
    # 2026-07: roles with i%3!=0 active (666 roles); those with i%4==0 & i%3!=0 (166 roles) escalated once (+10%)
    escalated_in_last = sum(1 for i in range(1000) if i % 3 != 0 and i % 4 == 0)
    active_in_last = sum(1 for i in range(1000) if i % 3 != 0)
    expected_last = active_in_last * 10_000.0 + escalated_in_last * 1_000.0
    assert frame.loc[months[-1], "gross_wages"] == pytest.approx(expected_last)
