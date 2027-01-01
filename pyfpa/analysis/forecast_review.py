# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Structural review controls for a monthly forecast frame.

The frame is the shape cashflow_from_config returns. Each control either passes
silently, fails with a stable code, or reports NOT_RUN when the frame lacks what
it needs, so an absent check is never mistaken for a passed one.
"""

from __future__ import annotations

import math
import numbers
from collections.abc import Iterator, Mapping
from dataclasses import dataclass
from enum import Enum
from typing import NamedTuple, SupportsFloat, cast

import numpy as np
import pandas as pd
from numpy.typing import NDArray

from pyfpa.config.schemas import EntityConfig

# Dollars. A difference up to half a cent is rounding in the frame, not a break.
_TOLERANCE = 0.005

_ROLL_FORWARD = frozenset({"ending_cash", "change_in_cash"})
type _Row = tuple[str, dict[str, float]]


class _Identity(NamedTuple):
    column: str
    add: tuple[str, *tuple[str, ...]]
    subtract: tuple[str, ...]

    @property
    def fields(self) -> tuple[str, ...]:
        return (self.column, *self.add, *self.subtract)

    def expected[T: (float, NDArray[np.float64])](self, values: Mapping[str, T]) -> T:
        # Keep the model's operation order, including exact integer subtotals.
        first, *rest = self.add
        total = values[first]
        for name in rest:
            total = total + values[name]
        for name in self.subtract:
            total = total - values[name]
        return total


def _identities(cfg: EntityConfig) -> tuple[_Identity, ...]:
    # Configuration determines required columns. A missing driver must fail review.
    costs = ("opex", "bad_debts") if cfg.working_capital.bad_debt_share else ("opex",)
    income = ("net_income", "da", "wc_cash_impact")
    provision = cfg.income_tax is not None
    return (
        _Identity("gross_profit", ("revenue",), ("cogs",)),
        _Identity("ebitda", ("gross_profit",), costs),
        _Identity("pretax_income", ("ebitda",), ("da", "interest")),
        _Identity("net_income", ("pretax_income",), ("tax",)),
        _Identity("operating_cash_flow", (*income, "tax") if provision else income,
                  ("tax_paid",) if provision else ()),
        _Identity("free_cash_flow", ("operating_cash_flow",), ("capex",)),
        _Identity("change_in_cash", ("free_cash_flow",), ("principal",)),
    )


class Status(str, Enum):
    FAIL = "FAIL"
    NOT_RUN = "NOT_RUN"


@dataclass(frozen=True)
class Finding:
    code: str
    status: Status
    period: str | None
    observed: float | None
    expected: float | None
    message: str


@dataclass(frozen=True)
class ForecastReview:
    findings: tuple[Finding, ...]

    @property
    def failed(self) -> bool:
        return any(finding.status is Status.FAIL for finding in self.findings)


def _index_problems(index: pd.Index, cfg: EntityConfig) -> list[str]:
    if not isinstance(index, pd.PeriodIndex) or index.freqstr != "M":
        return ["the index is not a monthly PeriodIndex"]
    problems = [f"duplicate month {period}" for period in index[index.duplicated()].unique()]
    expected = pd.period_range(cfg.start_month, periods=cfg.horizon_months, freq="M")
    problems += [f"missing month {period}" for period in expected.difference(index)]
    if len(index) and index[0] != expected[0]:
        problems.append(f"the forecast starts at {index[0]}, not the configured start {expected[0]}")
    if len(index) != cfg.horizon_months:
        problems.append(f"the forecast has {len(index)} months, not the configured length {cfg.horizon_months}")
    if not problems and not index.equals(expected):
        problems.append("the months are not in calendar order")
    return problems


def _number(value: object) -> float | None:
    if isinstance(value, bool) or not isinstance(value, numbers.Real) or _finite_float(value) is None:
        return None
    # Preserve integers. Arithmetic on a NumPy integer could wrap at 64 bits.
    return cast(float, value.item() if isinstance(value, np.generic) else value)


def _finite_float(value: SupportsFloat) -> float | None:
    """The result of a check's arithmetic as a float, or None when it overflows."""
    try:
        result = float(value)
    except OverflowError:  # integer arithmetic beyond the float range
        return None
    return result if math.isfinite(result) else None


def _all_checks_pass_float(
    forecast: pd.DataFrame,
    needed: frozenset[str],
    identities: tuple[_Identity, ...],
    opening_cash: float,
) -> bool:
    """Vectorised fast path when all needed columns are finite floats with zero findings."""
    arrays: dict[str, NDArray[np.float64]] = {}
    for column in needed:
        series = forecast[column]
        if not (isinstance(series.dtype, np.dtype) and series.dtype.kind == "f"):
            return False
        arrays[column] = series.to_numpy(dtype=np.float64, copy=False)
    # Every value enters a difference. NaN and infinity cannot satisfy the tolerance.
    with np.errstate(over="ignore", invalid="ignore"):
        for identity in identities:
            difference = arrays[identity.column] - identity.expected(arrays)
            if not np.all(np.abs(difference) <= _TOLERANCE):
                return False
        ending = arrays["ending_cash"]
        previous = np.concatenate(([opening_cash], ending[:-1]))
        expected_end = previous + arrays["change_in_cash"]
        return bool(np.all(np.abs(ending - expected_end) <= _TOLERANCE))


def _identity_findings(
    rows: list[_Row], identity: _Identity, unusable_columns: frozenset[str],
) -> Iterator[Finding]:
    column, fields = identity.column, identity.fields
    code = "FR-IDENTITY-" + column.upper().replace("_", "-")
    if not unusable_columns.isdisjoint(fields):
        yield Finding(code, Status.NOT_RUN, None, None, None,
                      f"{column} cannot be checked without one column each for " + ", ".join(fields))
        return
    for period, values in rows:
        if unusable := [name for name in fields if name not in values]:
            yield Finding(code, Status.NOT_RUN, period, None, None,
                          f"{column} cannot be checked in {period}; not a finite number: " + ", ".join(unusable))
            continue
        observed = float(values[column])
        try:
            expected = _finite_float(identity.expected(values))
        except OverflowError:  # A float operand can overflow an exact integer subtotal.
            expected = None
        if expected is None:
            yield Finding(code, Status.NOT_RUN, period, None, None,
                          f"{column} cannot be checked in {period}; its inputs' arithmetic overflows")
        elif abs(observed - expected) > _TOLERANCE:
            yield Finding(code, Status.FAIL, period, observed, expected,
                          f"{column} is {observed:,.2f} in {period}; its inputs give {expected:,.2f}")


def _cash_findings(rows: list[_Row], previous: float | None) -> Iterator[Finding]:
    for period, values in rows:
        closing, change = values.get("ending_cash"), values.get("change_in_cash")
        if previous is None or closing is None or change is None:
            yield Finding("FR-CASH-ROLLFORWARD", Status.NOT_RUN, period, None, None,
                          f"the cash roll-forward cannot be checked in {period}: opening cash, "
                          "closing cash or the month's change is not a finite number")
        elif (expected := _finite_float(previous + float(change))) is None:
            yield Finding("FR-CASH-ROLLFORWARD", Status.NOT_RUN, period, None, None,
                          f"the cash roll-forward cannot be checked in {period}: opening cash "
                          "plus the month's change overflows")
        elif abs((observed := float(closing)) - expected) > _TOLERANCE:
            yield Finding("FR-CASH-ROLLFORWARD", Status.FAIL, period, observed, expected,
                          f"closing cash is {observed:,.2f} in {period}; opening cash plus the "
                          f"month's change gives {expected:,.2f}")
        previous = float(closing) if closing is not None else None


def review_forecast(forecast: pd.DataFrame, cfg: EntityConfig) -> ForecastReview:
    """Check a forecast frame's month index, values, identities and cash roll-forward."""
    findings: list[Finding] = []
    index_problems = _index_problems(forecast.index, cfg)
    if index_problems:
        findings.append(Finding("FR-INDEX", Status.FAIL, None, None, None, "; ".join(index_problems)))

    identities = _identities(cfg)
    needed = _ROLL_FORWARD.union(*(identity.fields for identity in identities))
    missing = needed.difference(forecast.columns)
    if missing:
        findings.append(Finding("FR-MISSING-COLUMN", Status.FAIL, None, None, None,
                                "missing columns: " + ", ".join(sorted(missing))))

    # A repeated label makes row[column] a Series, so no check could read it.
    duplicated = needed.intersection(forecast.columns[forecast.columns.duplicated()])
    if duplicated:
        findings.append(Finding("FR-DUPLICATE-COLUMN", Status.FAIL, None, None, None,
                                "duplicate columns: " + ", ".join(sorted(duplicated))))
    unusable_columns = missing | duplicated

    if (
        not findings
        and len(forecast)
        and isinstance(opening := cfg.opening_balances.cash, float)
        and _all_checks_pass_float(forecast, needed, identities, float(opening))
    ):
        return ForecastReview(())

    present = sorted(needed - unusable_columns)
    rows: list[_Row] = []
    # iterrows can coerce integers to floats or real values to complex numbers.
    for period, *cells in forecast[present].itertuples(name=None):
        values: dict[str, float] = {}
        for column, cell in zip(present, cells, strict=True):
            if (value := _number(cell)) is None:
                findings.append(Finding("FR-NON-FINITE", Status.FAIL, str(period), None, None,
                                        f"{column} is not a finite number in {period}"))
            else:
                values[column] = value
        rows.append((str(period), values))

    for identity in identities:
        findings.extend(_identity_findings(rows, identity, unusable_columns))
    if index_problems or unusable_columns & _ROLL_FORWARD:
        findings.append(Finding("FR-CASH-ROLLFORWARD", Status.NOT_RUN, None, None, None,
                                "the cash roll-forward needs an ordered monthly index and one column each for "
                                "ending_cash and change_in_cash"))
    else:
        findings.extend(_cash_findings(rows, cfg.opening_balances.cash))

    return ForecastReview(tuple(findings))
