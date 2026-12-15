# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""PAYG instalments for quarterly payers, under Taxation Administration Act 1953, Schedule 1.

Sources, checked 29 September 2026 on the ATO legal database: section 45-61
(a quarter's instalment is due by the 21st of the month after the quarter; a
deferred BAS payer's by the 28th, or 28 February for the December quarter) and
section 45-110 (on the instalment income basis, the instalment is the
applicable instalment rate times the quarter's instalment income) and section
45-112 (otherwise the Commissioner notifies the amount for each quarter, and a
notice given after the quarter ends makes it due by the 21st day after the
notice, s 45-112(3)). A date that is not a business day moves to the next
business day, as the pack's BAS dates do.
"""

import math
from datetime import date
from sys import float_info

import pandas as pd
import pytest

from pyfpa.au.payg_instalments import (
    NotifiedAmount,
    payg_instalment_schedule,
    payments_by_month,
)

INCOME = pd.Series(1000.0, index=pd.period_range("2026-07", periods=6, freq="M"))


def _notice(amount: float, on: date = date(2026, 9, 1)) -> NotifiedAmount:
    """A notice given before either quarter in INCOME ends."""
    return NotifiedAmount(amount, on)


@pytest.mark.parametrize(
    ("deferred", "dates"),
    [
        (False, [date(2026, 10, 21), date(2027, 1, 21)]),
        # 28 February 2027 is a Sunday. Monday 1 March is Labour Day throughout
        # Western Australia, so s 8AAZMB gives 2 March.
        (True, [date(2026, 10, 28), date(2027, 3, 2)]),
    ],
)
def test_the_rate_method_takes_the_rate_of_each_quarters_income(deferred, dates):
    schedule = payg_instalment_schedule(INCOME, deferred_bas_payer=deferred, rate=0.05)
    assert schedule["quarter"].tolist() == ["2027Q1", "2027Q2"]
    assert schedule["due_date"].tolist() == dates
    assert schedule["amount"].tolist() == [150.0, 150.0]


def test_quarterly_income_keeps_small_amounts_before_applying_the_rate():
    income = pd.Series([1e16, 1.0, 1.0], index=INCOME.index[:3])
    schedule = payg_instalment_schedule(income, deferred_bas_payer=True, rate=0.5)
    assert schedule["amount"].tolist() == [5000000000000001.0]


def test_the_amount_method_pays_each_quarters_own_notified_amount():
    schedule = payg_instalment_schedule(INCOME, deferred_bas_payer=True,
                                        notified_amounts={"2026-09": _notice(400.0), "2026-12": _notice(420.0)})
    assert schedule["amount"].tolist() == [400.0, 420.0]
    assert schedule["due_date"].tolist() == [date(2026, 10, 28), date(2027, 3, 2)]


def test_a_notice_given_after_the_quarter_is_due_21_days_after_it():
    # s 45-112(3): the September quarter notified on 2 November 2026 is due by
    # 23 November, not 21 October; the December notice, given on 31 December,
    # is not after its quarter, so the usual 21 January date stands.
    notices = {"2026-09": _notice(400.0, date(2026, 11, 2)), "2026-12": _notice(420.0, date(2026, 12, 31))}
    schedule = payg_instalment_schedule(INCOME, deferred_bas_payer=False, notified_amounts=notices)
    assert schedule["due_date"].tolist() == [date(2026, 11, 23), date(2027, 1, 21)]


def test_a_late_notice_date_that_lands_on_a_weekend_moves_to_the_monday():
    # Notified on Saturday 3 October 2026: the 21st day after is Saturday 24
    # October, so the payment falls due on Monday 26 October.
    notices = {"2026-09": _notice(400.0, date(2026, 10, 3)), "2026-12": _notice(420.0)}
    schedule = payg_instalment_schedule(INCOME, deferred_bas_payer=True, notified_amounts=notices)
    assert schedule["due_date"].tolist()[0] == date(2026, 10, 26)


@pytest.mark.parametrize(
    ("quarter_end", "notified_on", "due"),
    [
        ("2026-09", date(2026, 10, 13), date(2026, 11, 4)),  # Melbourne Cup (VIC).
        ("2026-09", date(2026, 12, 3), date(2026, 12, 29)),  # Christmas Eve, then Christmas and Boxing Day.
        ("2026-09", date(2026, 12, 10), date(2027, 1, 4)),  # New Year's Eve, then New Year's Day.
    ],
)
def test_a_late_notice_date_on_a_holiday_the_atos_table_lists_moves_to_its_date(quarter_end, notified_on, due):
    income = pd.Series(1000.0, index=pd.period_range("2026-04", "2026-09", freq="M"))
    notices = {"2026-06": _notice(400.0), "2026-09": _notice(400.0)} | {quarter_end: _notice(400.0, notified_on)}
    schedule = payg_instalment_schedule(income, deferred_bas_payer=False, notified_amounts=notices)
    assert due in schedule["due_date"].tolist()


def test_a_notified_amount_needs_its_notice_date():
    with pytest.raises(TypeError, match="NotifiedAmount"):
        payg_instalment_schedule(INCOME, deferred_bas_payer=False,
                                 notified_amounts={"2026-09": 400.0, "2026-12": 420.0})  # type: ignore[dict-item]


def test_a_quarter_the_series_has_not_finished_is_left_out():
    schedule = payg_instalment_schedule(INCOME.iloc[:5], deferred_bas_payer=False, rate=0.05)
    assert schedule["quarter"].tolist() == ["2027Q1"]


def test_payments_by_month_is_ready_for_the_income_year_tax_schedule():
    schedule = payg_instalment_schedule(INCOME, deferred_bas_payer=True, rate=0.05)
    assert payments_by_month(schedule) == {"2026-10": 150.0, "2027-03": 150.0}


def test_payments_by_month_keeps_cents_when_large_amounts_cancel():
    schedule = pd.DataFrame({"due_date": [date(2027, 3, 2)] * 3, "amount": [1e16, 9.99, -1e16]})
    assert payments_by_month(schedule) == {"2027-03": 9.99}
    assert payments_by_month(schedule.iloc[::-1]) == {"2027-03": 9.99}


def test_signed_payment_totals_recover_from_intermediate_overflow():
    largest = float_info.max
    amounts = [largest, 2.0**969, 2.0**969, -largest]
    schedule = pd.DataFrame({"due_date": [date(2027, 3, 2)] * 4, "amount": amounts})
    assert payments_by_month(schedule) == {"2027-03": 2.0**970}


@pytest.mark.parametrize(("amounts", "error"), [
    ([float_info.max] * 2, ValueError),
    ([float_info.max, 2.0**970, math.ulp(0.0), -float_info.max], OverflowError),
])
def test_monthly_payment_totals_refuse_lossy_scaling_or_overflow(amounts, error):
    schedule = pd.DataFrame({"due_date": [date(2027, 3, 2)] * len(amounts), "amount": amounts})
    with pytest.raises(error, match="monthly tax payments"):
        payments_by_month(schedule)


@pytest.mark.parametrize(
    ("kwargs", "message"),
    [
        ({"rate": 0.05, "notified_amounts": {"2026-09": _notice(400.0)}}, "either rate or notified_amounts"),
        ({}, "either rate or notified_amounts"),
        ({"rate": 1.5}, "rate"),
        ({"notified_amounts": {"2026-09": _notice(400.0)}}, "no amount for the quarter ending 2026-12"),
        ({"notified_amounts": {"2026-09": _notice(-1.0), "2026-12": _notice(0.0)}}, "finite amount of 0 or more"),
        ({"notified_amounts": {"2026-09": _notice(float("nan")), "2026-12": _notice(0.0)}}, "finite amount of 0 or more"),
        ({"notified_amounts": {"2026-09": _notice(1.0), "2026-12": _notice(float("inf"))}}, "finite amount of 0 or more"),
        ({"notified_amounts": {"2026-09": _notice(1.0), "2026-12": _notice(1.0), "2027-03": _notice(1.0)}}, "does not finish: 2027-03"),
    ],
)
def test_the_method_must_be_stated_once(kwargs, message):
    with pytest.raises(ValueError, match=message):
        payg_instalment_schedule(INCOME, deferred_bas_payer=False, **kwargs)


def test_an_amount_for_a_quarter_the_income_does_not_finish_is_refused():
    # Five months finish only the September quarter, so a December amount has
    # no instalment to attach to and would otherwise vanish.
    with pytest.raises(ValueError, match="does not finish: 2026-12"):
        payg_instalment_schedule(INCOME.iloc[:5], deferred_bas_payer=False,
                                 notified_amounts={"2026-09": _notice(1.0), "2026-12": _notice(1.0)})


@pytest.mark.parametrize(
    ("change", "message"),
    [
        # July and September without August must not pass as a finished quarter.
        (lambda s: s.drop(s.index[1]), "missing"),
        (lambda s: s.iloc[[0, 1, 1, 2, 3, 4, 5]], "unique"),
        (lambda s: s.where(s.index != s.index[2], float("nan")), "finite"),
    ],
    ids=["gap", "repeat", "nan"],
)
def test_income_must_run_without_gaps_repeats_or_missing_values(change, message):
    with pytest.raises(ValueError, match=message):
        payg_instalment_schedule(change(INCOME), deferred_bas_payer=False, rate=0.05)


def test_income_must_start_at_a_quarter():
    with pytest.raises(ValueError, match="start at the beginning of a quarter"):
        payg_instalment_schedule(INCOME.iloc[1:], deferred_bas_payer=False, rate=0.05)


def test_a_shuffled_index_cannot_pass_a_quarter_that_starts_mid_way():
    # May to August stored July first: every month is there once, but the
    # June quarter holds only May and June and must not become an instalment.
    months = pd.PeriodIndex([pd.Period(m, freq="M") for m in ("2026-07", "2026-05", "2026-06", "2026-08")])
    with pytest.raises(ValueError, match="start at the beginning of a quarter"):
        payg_instalment_schedule(pd.Series(1000.0, index=months), deferred_bas_payer=False, rate=0.05)


def test_a_negative_month_is_refused_even_when_its_quarter_is_positive():
    # Instalment income is gross, so August's -200 cannot net against July and September.
    income = INCOME.where(INCOME.index != INCOME.index[1], -200.0)
    with pytest.raises(ValueError, match="gross income"):
        payg_instalment_schedule(income, deferred_bas_payer=False, rate=0.05)


def test_a_quarter_after_the_reviewed_horizon_is_refused():
    income = pd.Series(1000.0, index=pd.period_range("2027-04", periods=6, freq="M"))
    with pytest.raises(ValueError, match="verified only to 2027-06-30"):
        payg_instalment_schedule(income, deferred_bas_payer=False, rate=0.05)
