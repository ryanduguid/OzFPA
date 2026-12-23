---
name: fpa-au-payroll
description: Use when forecasting payroll costs for an Australian employer - superannuation guarantee, state payroll tax, workers compensation, leave provisions, headcount plans with start dates and vacancies.
---

# Australian payroll cost forecasting

## Workflow

1. Confirm jurisdictions. Ask which state(s)/territory(ies) employees
   work in; payroll tax is per-jurisdiction. Record in intake.
2. Build roles from the staffing plan, effective-dated. For each contractor,
   establish SG eligibility, including contracts wholly or principally for
   the person's labour, and set `sg_eligible` explicitly. Contractor status
   removes leave provisions; it does not establish an SG exemption.

   ```python
   from pyfpa.au import PayrollAssumptions, Role, payroll_forecast
   from pyfpa.au.calendar import fy_month_range

   roles = [
       Role(name="MD", annual_salary=220000, jurisdiction="VIC"),
       Role(name="Senior 2", annual_salary=140000, jurisdiction="VIC",
            start_month="2026-10", bonus_pct=0.10),
       Role(name="Eligible labour contractor", annual_salary=90000,
            jurisdiction="VIC", contractor=True, sg_eligible=True),
   ]
   frame = payroll_forecast(roles, fy_month_range(2027), PayrollAssumptions())
   ```

3. Wire `total_cash` into the cash model and `total_cost` into the P&L.
   The difference is leave provisioning (non-cash accrual).
4. Present assumptions to the user for ratification: workers comp rate
   (industry-specific, default 2%), payroll tax registration, LSL rate
   (jurisdiction-specific, default ~1.7%).

## Statutory rates

Effective-dated tables live in `pyfpa/au/data/`. `rate_at` resolves the
rate applying in any month, so backtests against FY2024 automatically
use 11%, not today's 12%. Never hardcode a super or payroll tax rate in
a generated model; load the table.

Keep the returned `Schedule`, including its `reviewed_until` horizon, through
the lookup. Converting it to a plain list loses that ceiling. A forecast beyond
the reviewed horizon requires source review and an explicit table update;
carrying the last entry forward is not evidence that it remains applicable.

## Known simplifications (state these to the user)

- Payroll tax: each month's wages multiplied by 12 choose the deduction and
  rate, so uneven wages can forecast lower or higher than the annual return
  where either changes with wages; the forecast warns above 1%. Grouping
  provisions and regional rates are NOT modelled. ACT wages above AUD 20m
  (AUD 50m before July 2026) and taxable wages in 2 or more jurisdictions above
  the lowest threshold among them are refused. `payroll_tax_registered=False`
  removes payroll tax everywhere for the whole forecast; do not use it to get
  past a refusal unless the employer is not liable anywhere in any month. For a grouped or multi-state employer, generate a
  company-specific calculator and register it as an entrypoint.
- SA: the forecast separates the liability threshold from the deduction and
  ramps the rate using each month's wages multiplied by 12. Use it for an
  ungrouped SA-only employer with a steady full-year wage run rate. Use an
  entity-specific calculator for grouping, part-year adjustments and annual
  reconciliation.
- NT: the AUD 2.5m annual deduction reduces by AUD 1 for every AUD 2 of
  annualised taxable wages above AUD 2.5m (zero at AUD 7.5m or more), using
  each month's wages multiplied by 12. Use it for an ungrouped NT-only
  employer with a steady full-year wage run rate. Use an entity-specific
  calculator for grouping, part-year adjustments, annual reconciliation and the 1 July 2026 6.5% rate
  for employers or groups with Australia-wide wages of AUD 100m or more.
- SG maximum contribution base not modelled (quarterly before 1 July 2026,
  annual from that date; only matters above AUD 62,500 of ordinary time
  earnings a quarter for 2025-26 or AUD 270,830 of qualifying earnings a year
  from one employer for 2026-27).
- PAYG withholding timing is not split out; `total_cash` assumes wages
  and withholding leave in the wage month. Add a lag in a generated
  skill if the company remits monthly/quarterly with material timing.

## Verification

- `pytest tests/test_au_payroll.py tests/test_au_rates.py`
- Reconcile one historical month of actual payroll against the model
  before trusting the forward view; record differences as corrections.
- For a calculator or policy-model comparison, fix the jurisdiction, dates,
  wage base, grouping and interstate assumptions first. Compare wages, SG,
  payroll tax and leave separately, including threshold and effective-date
  boundaries. Derive expected amounts from the relevant primary sources;
  a second tool with the same parameter data is not an independent check.
- Keep employer payroll cost separate from an employee's take-home pay.
  Establish whether a quoted package includes SG and which earnings form
  its base before entering `annual_salary`; verify any package conversion.
  This forecast does not calculate individual income tax, Medicare or HELP,
  and annual estimated tax divided by pay periods is not a withholding check.
