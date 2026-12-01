# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

from __future__ import annotations

import math
from collections.abc import Mapping
from datetime import timedelta
from typing import Annotated

import pandas as pd
from pydantic import BaseModel, ConfigDict, Field, ValidationInfo, field_validator

from pyfpa.cash13.forecast import cash13_forecast
from pyfpa.cash13.runway import runway_summary
from pyfpa.cash13.schemas import Cash13Config, WeeklyFlow

_STRICT = ConfigDict(extra="forbid", allow_inf_nan=False)

# The base plus this many named scenarios fits one side-by-side table.
MAX_SCENARIOS = 3


def _non_empty_name(value: str, label: str) -> str:
    cleaned = value.strip()
    if not cleaned:
        raise ValueError(f"{label} name must not be empty")
    return cleaned


def _reject_bool(value: object, label: str) -> object:
    if isinstance(value, bool):
        raise ValueError(f"{label} must be a number, not a boolean")
    return value


class FlowChange(BaseModel):
    """Change every base flow of one name: scale its amount, push it later, or both.

    A flow pushed past the horizon leaves the forecast, which is what a slipped
    receipt does to a 13-week view. A delay moves a monthly or quarterly flow's
    anchor_date by the same number of weeks, so it recurs on the later date's
    day of month."""

    model_config = _STRICT

    name: str
    amount_factor: float = Field(default=1.0, ge=0)
    delay_weeks: int = Field(default=0, ge=0)

    @field_validator("name")
    @classmethod
    def _name_not_empty(cls, value: str) -> str:
        return _non_empty_name(value, "flow")

    @field_validator("amount_factor", "delay_weeks", mode="before")
    @classmethod
    def _no_bool(cls, value: object, info: ValidationInfo) -> object:
        return _reject_bool(value, str(info.field_name))


_Week = Annotated[int, Field(ge=1)]
_Amount = Annotated[float, Field(ge=0)]


class Scenario(BaseModel):
    """A named set of declared changes to a base 13-week forecast."""

    model_config = _STRICT

    name: str
    opening_cash: float | None = None
    receipts: list[FlowChange] = Field(default_factory=list)
    disbursements: list[FlowChange] = Field(default_factory=list)
    add_receipts: list[WeeklyFlow] = Field(default_factory=list)
    add_disbursements: list[WeeklyFlow] = Field(default_factory=list)
    extra_receipts: dict[_Week, _Amount] = Field(default_factory=dict)
    extra_payments: dict[_Week, _Amount] = Field(default_factory=dict)

    @field_validator("name")
    @classmethod
    def _name_not_empty(cls, value: str) -> str:
        return _non_empty_name(value, "scenario")

    @field_validator("opening_cash", mode="before")
    @classmethod
    def _opening_cash_number(cls, value: object) -> object:
        return _reject_bool(value, "opening_cash")

    @field_validator("add_receipts", "add_disbursements")
    @classmethod
    def _added_flow_names(cls, flows: list[WeeklyFlow]) -> list[WeeklyFlow]:
        for flow in flows:
            _non_empty_name(flow.name, "flow")
        return flows

    @field_validator("extra_receipts", "extra_payments", mode="before")
    @classmethod
    def _extra_mapping(cls, value: object, info: ValidationInfo) -> object:
        if not isinstance(value, Mapping):
            return value
        for week, amount in value.items():
            if isinstance(week, (bool, float)):
                raise ValueError(f"{info.field_name} week must be a whole number")
            _reject_bool(amount, f"{info.field_name} amount")
        return value


def _changed(flows: list[WeeklyFlow], changes: list[FlowChange], side: str) -> list[WeeklyFlow]:
    by_name = {change.name: change for change in changes}
    if len(by_name) != len(changes):
        raise ValueError(f"a scenario changes one {side} name more than once")
    unknown = sorted(set(by_name) - {flow.name for flow in flows})
    if unknown:
        # A misspelt name would otherwise leave the scenario identical to the base.
        raise ValueError(f"no base {side} named {', '.join(map(repr, unknown))}")
    result = []
    for flow in flows:
        change = by_name.get(flow.name)
        if change is None:
            result.append(flow)
            continue
        amount = flow.amount * change.amount_factor
        if not math.isfinite(amount):
            raise ValueError(f"scaling {side} {flow.name!r} by {change.amount_factor} is not a finite amount")
        result.append(flow.model_copy(update={
            "amount": amount,
            "start_week": flow.start_week + change.delay_weeks,
            "end_week": None if flow.end_week is None else flow.end_week + change.delay_weeks,
            "anchor_date": (None if flow.anchor_date is None
                            else flow.anchor_date + timedelta(weeks=change.delay_weeks)),
        }))
    return result


def _extras(extras: dict[int, float], weeks: int, side: str) -> list[WeeklyFlow]:
    flows: list[WeeklyFlow] = []
    for week, amount in sorted(extras.items()):
        if week > weeks:
            raise ValueError(f"extra {side} week {week} must be at most {weeks}")
        flows.append(WeeklyFlow(name=f"extra {side} week {week}", amount=amount, start_week=week))
    return flows


def check_scenarios(scenarios: list[Scenario]) -> list[Scenario]:
    """Validate a scenario list: at most MAX_SCENARIOS, unique names and never 'base'."""
    if len(scenarios) > MAX_SCENARIOS:
        raise ValueError(f"at most {MAX_SCENARIOS} scenarios besides the base, got {len(scenarios)}")
    folded = [scenario.name.casefold() for scenario in scenarios]
    if "base" in folded or len(set(folded)) != len(folded):
        raise ValueError("scenario names must be unique and must not be 'base'")
    return scenarios


def apply_scenario(cfg: Cash13Config, scenario: Scenario) -> Cash13Config:
    """Return the base config with the scenario's changes and additions applied."""
    return cfg.model_copy(update={
        "opening_cash": cfg.opening_cash if scenario.opening_cash is None else scenario.opening_cash,
        "receipts": (_changed(cfg.receipts, scenario.receipts, "receipt") + scenario.add_receipts
                     + _extras(scenario.extra_receipts, cfg.weeks, "receipt")),
        "disbursements": (_changed(cfg.disbursements, scenario.disbursements, "disbursement")
                          + scenario.add_disbursements
                          + _extras(scenario.extra_payments, cfg.weeks, "payment")),
    })


def compare_scenarios(cfg: Cash13Config, scenarios: list[Scenario]) -> pd.DataFrame:
    """One row per scenario, base first: cash trough, its week, first negative week, closing cash."""
    check_scenarios(scenarios)
    rows = []
    for name, config in [("base", cfg)] + [(s.name, apply_scenario(cfg, s)) for s in scenarios]:
        weekly = cash13_forecast(config)
        rows.append({"scenario": name, **runway_summary(weekly, config.headroom_buffer),
                     "ending_cash": float(weekly["ending_cash"].iloc[-1])})
    # Nullable integer, so a scenario that never goes negative reads as missing, not NaN.
    integers = {"first_negative_week": "Int64"}
    if cfg.facility_limit is not None:
        integers["first_headroom_breach_week"] = "Int64"
    return pd.DataFrame(rows).astype(integers).set_index("scenario")


def comparison_records(table: pd.DataFrame) -> list[dict[str, object]]:
    """The comparison as plain rows for JSON: a missing week is None, a week list stays a list."""
    records: list[dict[str, object]] = []
    for name, row in table.iterrows():
        record: dict[str, object] = {"scenario": name}
        for column, value in row.items():
            if isinstance(value, list):
                record[str(column)] = value
            elif pd.isna(value):
                record[str(column)] = None
            else:
                record[str(column)] = value.item() if hasattr(value, "item") else value
        records.append(record)
    return records
