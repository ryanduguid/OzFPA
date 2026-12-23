# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Australian payroll cost forecasting.

Produces a monthly payroll cost and cash frame from effective-dated
roles: gross wages, superannuation guarantee, state payroll tax,
workers compensation, and leave provisions.

Forecast-grade simplifications, stated openly:

- SG is applied to gross wages + bonuses as a proxy for the SG earnings
  base (ordinary time earnings before 1 July 2026, qualifying earnings from
  that date); the maximum contribution base (quarterly before 1 July 2026,
  annual from that date) is not modelled.
- Contractor status determines leave provisions, not SG eligibility.
  Establish SG eligibility separately, including the labour-contract rules.
- Payroll tax applies to taxable wages (gross + super, which is how the Acts
  define taxable wages) for an ungrouped employer with wages in one
  jurisdiction. Taxable wages in 2 or more jurisdictions anywhere in the
  forecast are refused, because each deduction would have to be apportioned.
- Each month's wages are multiplied by 12 to choose the threshold, deduction
  and rate, and a twelfth of the resulting annual tax is that month's cost.
  Months are not rounded. 12 equal months add up to the annual liability;
  uneven or part-year wages do not where a deduction or rate changes with
  wages. There is no annual reconciliation or statutory monthly return.
- VIC, QLD, WA and NT reduce the deduction as wages rise, SA ramps the rate,
  QLD charges a higher rate above $6.5m, TAS has 2 rates, and VIC surcharges
  and the QLD mental health levy apply above $10m. Regional rates, the ACT
  rates above $20m ($50m before 1 July 2026) and the NT $100m+ rate are not
  modelled.
- Leave provisions are accrual percentages of gross wages, not cash.
  The cash view excludes them; the P&L view includes them.
"""

from __future__ import annotations

from math import fma, inf, isfinite

import pandas as pd
from pydantic import BaseModel, Field, field_validator, model_validator

from pyfpa.au.calendar import require_iso
from pyfpa.au.rates import (
    PayrollTaxEntry,
    RateEntry,
    load_payroll_tax_table,
    load_super_guarantee_table,
    payroll_tax_at,
    rate_at,
)

_MONTHS_PER_YEAR = 12


class Role(BaseModel):
    """One role (or vacancy) with an effective employment window."""

    name: str
    annual_salary: float = Field(ge=0)
    fte: float = Field(default=1.0, ge=0, le=1)
    jurisdiction: str = "NSW"
    start_month: str | None = None  # YYYY-MM; None = employed from horizon start
    end_month: str | None = None    # YYYY-MM inclusive; None = employed to horizon end
    bonus_pct: float = Field(default=0.0, ge=0)   # annual bonus as pct of salary
    annual_escalation_rate: float = Field(default=0.0, gt=-1)  # annual WPI/CPI review step
    escalation_month: int = Field(default=7, ge=1, le=12)  # 7 = July review month
    contractor: bool = False  # True: no leave provisions; payroll tax still applies
    sg_eligible: bool | None = None  # Established eligibility; required for contractors

    @model_validator(mode="after")
    def _require_contractor_sg_status(self) -> Role:
        if self.start_month and self.end_month and pd.Period(self.start_month, freq="M") > pd.Period(self.end_month, freq="M"):
            raise ValueError("start_month must not follow end_month")
        if self.contractor and self.sg_eligible is None:
            raise ValueError("Set sg_eligible after assessing the contractor's SG eligibility")
        return self

    @field_validator("annual_escalation_rate")
    @classmethod
    def _finite_escalation(cls, v: float) -> float:
        if not isfinite(v):
            raise ValueError("annual_escalation_rate must be finite")
        return v

    @field_validator("name")
    @classmethod
    def _name_not_empty(cls, v: str) -> str:
        if not v.strip():
            raise ValueError("name must not be empty")
        return v.strip()

    @field_validator("start_month", "end_month")
    @classmethod
    def _valid_month(cls, v: str | None) -> str | None:
        if v is None:
            return v
        require_iso(v, "month")
        try:
            pd.Period(v, freq="M")
        except Exception as e:
            raise ValueError(f"month must be YYYY-MM, got {v!r}") from e
        return v


class PayrollAssumptions(BaseModel):
    """Entity-level payroll assumptions."""

    workers_comp_rate: float = Field(default=0.02, ge=0, le=1)
    annual_leave_weeks: float = Field(default=4.0, ge=0)
    lsl_accrual_pct: float = Field(default=0.017, ge=0, le=1)  # ~8.67 wks over 10 yrs
    payroll_tax_registered: bool = True

    @property
    def annual_leave_pct(self) -> float:
        return self.annual_leave_weeks / 52.0


def _employed(role: Role, period: pd.Period) -> bool:
    before_start = role.start_month is not None and period < pd.Period(
        role.start_month, freq="M"
    )
    after_end = role.end_month is not None and period > pd.Period(
        role.end_month, freq="M"
    )
    return not (before_start or after_end)


def _escalation_steps(anchor: pd.Period, period: pd.Period, review_month: int) -> int:
    """Count occurrences of `review_month` strictly after `anchor` up to `period`."""
    if period <= anchor:
        return 0
    anchor_year = int(anchor.year)
    anchor_month = int(anchor.month)
    period_year = int(period.year)
    period_month = int(period.month)
    first_year = anchor_year + (1 if anchor_month >= review_month else 0)
    last_year = period_year - (1 if period_month < review_month else 0)
    return max(0, last_year - first_year + 1)


def _annual_excess(taxable: float, start: float) -> float:
    """Annualised wages above `start`, or nil."""
    annualised_wages = taxable * _MONTHS_PER_YEAR
    if isfinite(annualised_wages):
        return max(0.0, annualised_wages - start)
    # Fuse the product and subtraction when the excess could still fit.
    try:
        return max(0.0, fma(taxable, _MONTHS_PER_YEAR, -start))
    except OverflowError:
        return inf


def _payroll_tax_amount(entry: PayrollTaxEntry, taxable: float) -> float:
    if taxable * _MONTHS_PER_YEAR <= entry.annual_threshold:
        return 0.0
    deduction = (
        entry.annual_threshold if entry.annual_deduction is None else entry.annual_deduction
    )
    rate = entry.rate
    # The half-cent stops float noise from moving wages at the limit past it.
    if entry.higher_rate and _annual_excess(taxable, entry.higher_rate.above) > 0.005:
        rate = entry.higher_rate.rate
    if entry.annual_rate_ramp_width:
        rate *= min(1.0, _annual_excess(taxable, entry.annual_threshold) / entry.annual_rate_ramp_width)
    if entry.deduction_taper_rate:
        start = (
            entry.annual_threshold
            if entry.deduction_taper_from is None
            else entry.deduction_taper_from
        )
        deduction = max(0.0, deduction - _annual_excess(taxable, start) * entry.deduction_taper_rate)
    tax = max(0.0, taxable - deduction / _MONTHS_PER_YEAR) * rate
    for extra in entry.extra_rates:
        tax += max(0.0, taxable - extra.above / _MONTHS_PER_YEAR) * extra.rate
    return tax


def payroll_forecast(
    roles: list[Role],
    months: pd.PeriodIndex,
    assumptions: PayrollAssumptions | None = None,
    sg_table: list[RateEntry] | None = None,
    payroll_tax_table: list[PayrollTaxEntry] | None = None,
) -> pd.DataFrame:
    """Monthly payroll cost frame over `months`.

    Columns: gross_wages, bonuses, super_guarantee, payroll_tax,
    workers_comp, leave_provisions, total_cost (P&L view),
    total_cash (excludes leave provisions).
    """
    if not isinstance(months, pd.PeriodIndex) or months.freqstr != "M" or not months.is_unique:
        raise ValueError("payroll requires a unique monthly PeriodIndex")
    assumptions = assumptions or PayrollAssumptions()
    sg_table = sg_table or load_super_guarantee_table()
    payroll_tax_table = payroll_tax_table or load_payroll_tax_table()

    columns = [
        "gross_wages",
        "bonuses",
        "super_guarantee",
        "payroll_tax",
        "workers_comp",
        "leave_provisions",
        "total_cost",
        "total_cash",
    ]
    frame = pd.DataFrame(0.0, index=months, columns=columns)
    if len(months) == 0:
        return frame
    taxable_jurisdictions: set[str] = set()

    first_month = months[0]
    for period in months:
        sg_rate = rate_at(sg_table, period)
        gross = 0.0
        bonuses = 0.0
        sg = 0.0
        leave = 0.0
        taxable_by_jurisdiction: dict[str, float] = {}
        for role in roles:
            if not _employed(role, period):
                continue
            scale = 1.0
            if abs(role.annual_escalation_rate) > 0.0:
                anchor = (
                    pd.Period(role.start_month, freq="M")
                    if role.start_month is not None
                    else first_month
                )
                steps = _escalation_steps(anchor, period, role.escalation_month)
                if steps:
                    try:
                        scale = (1.0 + role.annual_escalation_rate) ** steps
                    except OverflowError as exc:
                        raise ValueError("escalated salary overflows finite range") from exc
            monthly_salary = role.annual_salary * scale * role.fte / _MONTHS_PER_YEAR
            if not isfinite(monthly_salary):
                raise ValueError("escalated salary overflows finite range")
            monthly_bonus = monthly_salary * role.bonus_pct
            gross += monthly_salary
            bonuses += monthly_bonus
            role_sg = 0.0 if role.sg_eligible is False else (monthly_salary + monthly_bonus) * sg_rate
            sg += role_sg
            if not role.contractor:
                leave += monthly_salary * (
                    assumptions.annual_leave_pct + assumptions.lsl_accrual_pct
                )
            key = role.jurisdiction.strip().upper()
            taxable_by_jurisdiction[key] = (
                taxable_by_jurisdiction.get(key, 0.0)
                + monthly_salary
                + monthly_bonus
                + role_sg
            )

        payroll_tax = 0.0
        if assumptions.payroll_tax_registered:
            taxable_jurisdictions.update(
                key for key, amount in taxable_by_jurisdiction.items() if amount > 0
            )
            if len(taxable_jurisdictions) > 1:
                raise ValueError(
                    f"interstate payroll tax is not modelled: wages in "
                    f"{', '.join(sorted(taxable_jurisdictions))} need each deduction apportioned "
                    "by its share of Australian wages. Use each revenue office's calculator, or "
                    "set payroll_tax_registered=False if the employer is not liable"
                )
            for jurisdiction, taxable in taxable_by_jurisdiction.items():
                entry = payroll_tax_at(payroll_tax_table, jurisdiction, period)
                payroll_tax += _payroll_tax_amount(entry, taxable)

        # Every state's workers compensation wage definition includes bonuses, and
        # the payroll tax base above already does. Excluding them here understated
        # the premium for any role with a non-zero bonus_pct.
        workers_comp = (gross + bonuses) * assumptions.workers_comp_rate
        frame.loc[period, "gross_wages"] = gross
        frame.loc[period, "bonuses"] = bonuses
        frame.loc[period, "super_guarantee"] = sg
        frame.loc[period, "payroll_tax"] = payroll_tax
        frame.loc[period, "workers_comp"] = workers_comp
        frame.loc[period, "leave_provisions"] = leave
        cash = gross + bonuses + sg + payroll_tax + workers_comp
        frame.loc[period, "total_cost"] = cash + leave
        frame.loc[period, "total_cash"] = cash

    return frame
