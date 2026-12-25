# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Effective-dated statutory rate tables for the Australian pack.

Rates and thresholds live in YAML data files under ``pyfpa/au/data/``,
each entry carrying ``from`` (effective date), the value, and a
``source_url``. Nothing statutory is hardcoded in engine modules; a
forecast for FY2027 and a backtest against FY2025 both resolve the rate
that applied at the time. Each table's earliest ``from`` date bounds the
backtest: payroll-tax entries start on 1 July 2024 (1 July 2025 for VIC
and NT), and a lookup before a table's first entry raises ``ValueError``.
"""

from __future__ import annotations

from collections.abc import Iterable
from datetime import date
from functools import cache
from importlib import resources
from typing import Any, TypeVar, cast

import pandas as pd
import yaml
from pydantic import BaseModel, Field, field_validator

from pyfpa.au.calendar import require_iso


class RateEntry(BaseModel):
    """One effective-dated value in a rate schedule."""

    effective_from: date = Field(alias="from")
    rate: float = Field(ge=0)
    source_url: str = ""

    model_config = {"populate_by_name": True, "frozen": True}


class RateAbove(BaseModel):
    """A rate that applies once annual wages pass `above`."""

    above: float = Field(ge=0)
    rate: float = Field(ge=0, le=1)

    model_config = {"frozen": True}


class PayrollTaxEntry(BaseModel):
    """One jurisdiction's payroll tax settings from an effective date.

    The deduction reduces by `deduction_taper_rate` for each dollar of annual
    wages above `deduction_taper_from` (`annual_threshold` when unset).
    `higher_rate` replaces `rate` on all wages; each of `extra_rates` is added
    to the wages above its own level only. Wages above `refuse_above` are refused.
    """

    jurisdiction: str
    effective_from: date = Field(alias="from")
    rate: float = Field(ge=0, le=1)
    annual_threshold: float = Field(ge=0)
    annual_deduction: float | None = Field(default=None, ge=0)
    annual_rate_ramp_width: float = Field(default=0, ge=0)
    deduction_taper_rate: float = Field(default=0.0, ge=0, le=1)
    deduction_taper_from: float | None = Field(default=None, ge=0)
    higher_rate: RateAbove | None = None
    extra_rates: tuple[RateAbove, ...] = ()
    refuse_above: float | None = Field(default=None, ge=0)
    notes: str = ""
    source_url: str = ""

    model_config = {"populate_by_name": True, "frozen": True}

    @field_validator("jurisdiction")
    @classmethod
    def _upper(cls, v: str) -> str:
        return v.strip().upper()


JURISDICTIONS = ("NSW", "VIC", "QLD", "WA", "SA", "TAS", "ACT", "NT")

_Entry = TypeVar("_Entry", bound=BaseModel)


class Schedule(list[_Entry]):
    """A rate table together with the date its maintainer verified it to.

    The last entry in a table is open-ended, so without a ceiling a lookup
    for 2031 silently returns whatever was current when the table was last
    checked. ``reviewed_until`` is that check's horizon; a lookup past it
    raises until someone re-verifies the sources and moves the date.
    """

    def __init__(self, entries: Iterable[_Entry], reviewed_until: date | None) -> None:
        super().__init__(entries)
        self.reviewed_until = reviewed_until


@cache
def _parse_yaml(name: str) -> dict[str, Any]:
    ref = resources.files("pyfpa.au.data").joinpath(name)
    loaded: dict[str, Any] = yaml.safe_load(ref.read_text(encoding="utf-8"))
    return loaded


def _clone_value(value: Any) -> Any:
    """Copy nested dicts and lists so caller mutations never reach the cache."""
    if isinstance(value, dict):
        return {k: _clone_value(v) for k, v in value.items()}
    if isinstance(value, list):
        return [_clone_value(v) for v in value]
    return value


def _load_yaml(name: str) -> dict[str, Any]:
    # Each caller gets its own copy, so mutating one cannot change the cache.
    return cast(dict[str, Any], _clone_value(_parse_yaml(name)))


_default_load_yaml = _load_yaml


def _reviewed_until(raw: dict[str, Any], name: str) -> date:
    value = raw.get("reviewed_until")
    if not isinstance(value, date):
        raise ValueError(f"{name} must state reviewed_until as an ISO date")
    return value


def _build_rate_schedule(raw: dict[str, Any], name: str) -> tuple[tuple[RateEntry, ...], date]:
    entries = tuple(
        sorted(
            (RateEntry.model_validate(item) for item in raw["schedule"]),
            key=lambda e: e.effective_from,
        )
    )
    return entries, _reviewed_until(raw, name)


@cache
def _cached_rate_schedule(name: str) -> tuple[tuple[RateEntry, ...], date]:
    return _build_rate_schedule(_parse_yaml(name), name)


def _rate_schedule(name: str) -> Schedule[RateEntry]:
    if _load_yaml is _default_load_yaml:
        entries, reviewed_until = _cached_rate_schedule(name)
    else:
        entries, reviewed_until = _build_rate_schedule(_load_yaml(name), name)
    return Schedule(entries, reviewed_until)


def load_super_guarantee_table() -> Schedule[RateEntry]:
    """Super guarantee rate schedule, oldest first."""
    return _rate_schedule("super_guarantee.yaml")


def load_gic_table() -> Schedule[RateEntry]:
    """General interest charge annual rates by quarter, oldest first."""
    return _rate_schedule("gic.yaml")


def _build_payroll_tax_table(raw: dict[str, Any]) -> tuple[tuple[PayrollTaxEntry, ...], date]:
    entries = tuple(
        sorted(
            (PayrollTaxEntry.model_validate(item) for item in raw["jurisdictions"]),
            key=lambda e: (e.jurisdiction, e.effective_from),
        )
    )
    return entries, _reviewed_until(raw, "payroll_tax.yaml")


@cache
def _cached_payroll_tax_table() -> tuple[tuple[PayrollTaxEntry, ...], date]:
    return _build_payroll_tax_table(_parse_yaml("payroll_tax.yaml"))


def load_payroll_tax_table() -> Schedule[PayrollTaxEntry]:
    """Payroll tax rate/threshold entries for all jurisdictions, oldest first."""
    if _load_yaml is _default_load_yaml:
        entries, reviewed_until = _cached_payroll_tax_table()
    else:
        entries, reviewed_until = _build_payroll_tax_table(_load_yaml("payroll_tax.yaml"))
    return Schedule(entries, reviewed_until)


def _within_review(entries: list[Any], when_date: date) -> None:
    _require_reviewed(getattr(entries, "reviewed_until", None), when_date)


def require_dates_reviewed(name: str, when: date) -> None:
    """Raise when a due date is sought past `name`'s reviewed_until."""
    _require_reviewed(_reviewed_until(_load_yaml(name), name), when)


def load_super_guarantee_data() -> dict[str, Any]:
    """Super guarantee due-date rules; the rate schedule loads through load_super_guarantee_table."""
    return _load_yaml("super_guarantee.yaml")


def load_payroll_tax_data() -> dict[str, Any]:
    """Payroll tax due-date rules; the rate entries load through load_payroll_tax_table."""
    return _load_yaml("payroll_tax.yaml")


def _require_reviewed(reviewed_until: date | None, when_date: date) -> None:
    if reviewed_until is not None and when_date > reviewed_until:
        raise ValueError(
            f"the schedule was verified only to {reviewed_until.isoformat()}; re-verify it "
            f"against its sources and extend reviewed_until before forecasting "
            f"{when_date.isoformat()}"
        )


def load_gst_bas_data() -> dict[str, Any]:
    """GST rate, registration/lodgment thresholds and BAS due-date rules."""
    return _load_yaml("gst_bas.yaml")


def load_company_tax_data() -> dict[str, Any]:
    """Company income tax payment dates by income year and lodgment program row."""
    return _load_yaml("company_tax.yaml")


def load_individual_trust_tax_data() -> dict[str, Any]:
    """Individual and trust lodgment due dates and income tax payment dates by income year."""
    return _load_yaml("individual_trust_tax.yaml")


def load_fbt_data() -> dict[str, Any]:
    """FBT return and payment dates."""
    return _load_yaml("fbt.yaml")


def load_public_holidays() -> dict[str, Any]:
    """Whole-of-state public holidays by date, and the span they were verified for."""
    return _load_yaml("public_holidays.yaml")


def require_holidays_reviewed(day: date) -> None:
    """Raise when `day` falls outside the span public_holidays.yaml was verified for."""
    raw = load_public_holidays()
    if day < raw["reviewed_from"]:
        raise ValueError(
            f"public holidays start on {raw['reviewed_from'].isoformat()}, so "
            f"{day.isoformat()} cannot be shown to be a business day"
        )
    _require_reviewed(_reviewed_until(raw, "public_holidays.yaml"), day)


def rate_at(entries: list[RateEntry], when: date | str | pd.Period) -> float:
    """Rate applying on `when` from an effective-dated schedule.

    Accepts a date, ISO string, or monthly Period (start of month is used).
    Raises ValueError when `when` predates the whole schedule or falls after
    the date the schedule was verified to.
    """
    when_date = _as_date(when)
    _within_review(entries, when_date)
    applicable = [e for e in entries if e.effective_from <= when_date]
    if not applicable:
        raise ValueError(f"no rate effective on {when_date.isoformat()}")
    return max(applicable, key=lambda e: e.effective_from).rate


def payroll_tax_at(
    entries: list[PayrollTaxEntry], jurisdiction: str, when: date | str | pd.Period
) -> PayrollTaxEntry:
    """Payroll tax entry for `jurisdiction` applying on `when`."""
    when_date = _as_date(when)
    _within_review(entries, when_date)
    key = jurisdiction.strip().upper()
    if key not in JURISDICTIONS:
        raise ValueError(f"unknown jurisdiction {jurisdiction!r}; expected one of {JURISDICTIONS}")
    applicable = [
        e for e in entries if e.jurisdiction == key and e.effective_from <= when_date
    ]
    if not applicable:
        raise ValueError(f"no {key} payroll tax entry effective on {when_date.isoformat()}")
    return max(applicable, key=lambda e: e.effective_from)


def _as_date(when: date | str | pd.Period) -> date:
    if isinstance(when, pd.Period):
        return cast(date, when.to_timestamp(how="start").date())
    if isinstance(when, str):
        return cast(date, pd.Timestamp(require_iso(when, "rate date")).date())
    return when
