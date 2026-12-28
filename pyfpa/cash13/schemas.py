from __future__ import annotations

from datetime import date
from typing import Literal

from pydantic import (
    BaseModel,
    ConfigDict,
    Field,
    ValidationInfo,
    field_validator,
    model_validator,
)

# The weekly cash contract follows the entity config: an unrecognised key is a
# mistake, and every number must be finite. Accepting extras let a misspelt
# field fall back to its default with no word to the person who wrote it, and a
# NaN opening balance turned every ending_cash row into NaN.
_STRICT = ConfigDict(extra="forbid", allow_inf_nan=False)


def non_empty_name(value: str, label: str) -> str:
    """Return `value` trimmed, refusing an empty or whitespace-only name."""
    cleaned = value.strip()
    if not cleaned:
        raise ValueError(f"{label} name must not be empty")
    return cleaned


def require_number(value: object, label: str, *, allow_none: bool = False) -> object:
    """Require an uncoerced int or float (never a bool or string)."""
    if allow_none and value is None:
        return None
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ValueError(f"{label} must be a number")
    return value


def require_int(value: object, label: str, *, allow_none: bool = False) -> object:
    """Require an uncoerced whole integer (never a bool, float or string)."""
    if allow_none and value is None:
        return None
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValueError(f"{label} must be a whole number")
    return value


class WeeklyFlow(BaseModel):
    """A scheduled cash flow. `amount` is a magnitude (>=0); whether it is a
    receipt or disbursement is determined by which list it lives in.

    `once`, `weekly` and `biweekly` count in weeks from `start_week`.
    `monthly` and `quarterly` recur every 1 or 3 months from `anchor_date`, on
    its day of month or the month's last day when that is earlier (the 31st
    falls on 30 April and on 28 or 29 February). Each date lands
    in the week that contains it, counted from the config's `window_start`.
    `start_week` and `end_week` bound the weeks every recurrence can land in."""

    model_config = _STRICT

    name: str
    amount: float = Field(ge=0)
    start_week: int = Field(ge=1)
    recurrence: Literal["once", "weekly", "biweekly", "monthly", "quarterly"] = "once"
    end_week: int | None = Field(default=None, ge=1)
    anchor_date: date | None = None

    @field_validator("name")
    @classmethod
    def _name_not_empty(cls, value: str) -> str:
        return non_empty_name(value, "flow")

    @field_validator("amount", mode="before")
    @classmethod
    def _amount_number(cls, value: object) -> object:
        return require_number(value, "amount")

    @field_validator("start_week", mode="before")
    @classmethod
    def _start_week_int(cls, value: object) -> object:
        return require_int(value, "start_week")

    @field_validator("end_week", mode="before")
    @classmethod
    def _end_week_int(cls, value: object) -> object:
        return require_int(value, "end_week", allow_none=True)

    @model_validator(mode="after")
    def _end_after_start(self) -> WeeklyFlow:
        if self.end_week is not None and self.end_week < self.start_week:
            raise ValueError("end_week must be >= start_week")
        return self

    @model_validator(mode="after")
    def _anchor_for_monthly_and_quarterly(self) -> WeeklyFlow:
        if (self.recurrence in ("monthly", "quarterly")) != (self.anchor_date is not None):
            raise ValueError("a monthly or quarterly flow needs an anchor_date, and no other flow takes one")
        return self


class Cash13Config(BaseModel):
    model_config = _STRICT

    opening_cash: float
    weeks: int = Field(default=13, ge=1, le=52)
    receipts: list[WeeklyFlow] = Field(default_factory=list)
    disbursements: list[WeeklyFlow] = Field(default_factory=list)
    # A magnitude: the approved overdraft or facility limit. Without drawn debt
    # or facility flows it models capacity only; with opening_drawn,
    # facility_draws or facility_repayments it tracks drawn debt and unused
    # credit separately.
    facility_limit: float | None = Field(default=None, ge=0)
    opening_drawn: float = Field(default=0.0, ge=0)
    # Optional annual nominal rate on the revolving facility (e.g. 0.08 for 8% p.a.).
    # When supplied, deducts weekly interest `drawn * facility_rate / 52` from cash.
    facility_rate: float | None = Field(default=None, ge=0, le=1)
    headroom_buffer: float = Field(default=0.0, ge=0)
    facility_draws: list[WeeklyFlow] = Field(default_factory=list)
    facility_repayments: list[WeeklyFlow] = Field(default_factory=list)
    # Opt-in liquidity policy: auto_draw keeps ending cash at or above min_cash
    # using unused facility capacity; sweep_surplus repays drawn debt from cash
    # above (min_cash or 0) + headroom_buffer; min_liquidity flags weekly
    # covenant breaches against headroom (with a facility) or ending_cash.
    min_cash: float | None = Field(default=None, ge=0)
    auto_draw: bool = False
    sweep_surplus: bool = False
    min_liquidity: float | None = Field(default=None, ge=0)
    # The first day of week 1: week n runs for 7 days from window_start plus
    # 7(n - 1) days, as gst_weekly_flows and settlement_weekly_flows count.
    # Monthly and quarterly flows need it to place their dates.
    window_start: date | None = None
    # What the reader must check, such as a payment left out. The workbook,
    # briefing and command output repeat these. Left out when empty: 0.19.0 and
    # earlier refuse a configuration that has it.
    notes: list[str] = Field(default_factory=list, exclude_if=lambda notes: not notes)

    @field_validator("opening_drawn", mode="before")
    @classmethod
    def _opening_drawn_number(cls, value: object) -> object:
        return require_number(value, "opening_drawn")

    @field_validator("facility_rate", "min_cash", "min_liquidity", mode="before")
    @classmethod
    def _optional_policy_number(cls, value: object, info: ValidationInfo) -> object:
        return require_number(value, str(info.field_name), allow_none=True)

    @field_validator("auto_draw", "sweep_surplus", mode="before")
    @classmethod
    def _strict_policy_flag(cls, value: object, info: ValidationInfo) -> object:
        if not isinstance(value, bool):
            raise ValueError(f"{info.field_name} must be a boolean")
        return value

    @model_validator(mode="after")
    def _buffer_needs_a_limit(self) -> Cash13Config:
        if self.facility_limit is None:
            if self.headroom_buffer > 0:
                raise ValueError("headroom_buffer needs a facility_limit")
            if self.opening_drawn > 0 or self.facility_draws or self.facility_repayments:
                raise ValueError("opening_drawn, facility_draws and facility_repayments need a facility_limit")
            if self.facility_rate is not None:
                raise ValueError("facility_rate needs a facility_limit")
            if self.auto_draw or self.sweep_surplus:
                raise ValueError("auto_draw and sweep_surplus need a facility_limit")
        elif self.opening_drawn > self.facility_limit:
            raise ValueError("opening_drawn exceeds facility_limit")
        if self.auto_draw and self.min_cash is None:
            raise ValueError("auto_draw needs min_cash")
        return self

    @model_validator(mode="after")
    def _dated_flows_need_a_window(self) -> Cash13Config:
        flows = [*self.receipts, *self.disbursements, *self.facility_draws, *self.facility_repayments]
        if self.window_start is None and any(flow.anchor_date is not None for flow in flows):
            raise ValueError("monthly and quarterly flows need a window_start")
        return self
