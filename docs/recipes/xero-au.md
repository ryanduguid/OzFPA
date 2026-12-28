# Recipe: Xero Australia data access

Reusable recipe for identifying, requesting, mapping, testing and
reconciling Xero report exports for an Australian entity. Follows the
`pull_edgar.py` pattern: fixture-first, source-registered, mapped
exactly, reconciled before use. No credentials in this repo - the live
connector is generated per company and uses host-managed OAuth.

## What to request from the client

From Xero, Reporting > All reports, obtain these reports:

1. **Profit and Loss** - the modelling period, monthly if the forecast
   needs monthly actuals. Keep a separate tracking comparison when departments
   or business units matter; select tracking mode as described below.
2. **Balance Sheet** - as at the model's opening date.
3. **Account Transactions** (optional) - for GST verification on
   specific accounts when the P&L/BS don't tie to the BAS.

The P&L and Balance Sheet export menus observed in Demo Company (AU) on
13 September 2026 offered Excel, PDF and Google Sheets, with no CSV option.
Choose Excel, let Excel recalculate, then save the required worksheet as
CSV UTF-8. Keep the original workbook and record the conversion in the source
manifest. The reader accepts CSV, not an `.xlsx` renamed to `.csv`.

Ask whether reports were run GST-inclusive or GST-exclusive. Xero
defaults to exclusive; BAS-cash modelling breaks if an inclusive
export is treated as exclusive. If the client doesn't know, get the
report settings or an independently reconciled GST-exclusive revenue total
for the same accounts, period and accounting basis. Use that total with
`detect_gst_inclusive`. Without a usable control, it returns `None`.
BAS 1A is GST on sales, not total revenue. Bank deposits also need reconciliation
for timing and non-revenue receipts before they can support a revenue control.

## Load and inspect

For a saved P&L, the native command returns the posting rows and totals by
account and tracking option. This example uses a fictional, independently
reconciled GST-exclusive revenue control of $111,000.

```powershell
au-fpa-pack xero-report .\data\xero_pl_jul2026.csv --gst-exclusive-control 111000.00
```

Read `gst_inclusive` as a comparison only. A result of `false` is consistent
with exclusive revenue, `true` with inclusive revenue and `null` with neither
conclusion. Omit the option if you lack a control. The receipt then omits the
field. For a tracking comparison add `--tracking-comparison` and supply a
control covering the same options, including unassigned amounts.

Python callers can use the same comparison.

```python
from pyfpa.io.xero_au import read_xero_report, detect_gst_inclusive

pl = read_xero_report("data/xero_pl_jul2026.csv")
pl.by_account()        # {account: amount} summed across tracking
pl.by_tracking()       # {"North": {...}, "South": {...}, "(untracked)": {...}}
flag = detect_gst_inclusive(pl, control_total=111000.00)
# False -> consistent with exclusive; True -> consistent with inclusive.
# None -> undetermined. Confirm the report basis before modelling.
```

An inclusive result calls for a GST-exclusive re-export. For a wholly taxable
amount at 10%, divide by 1.1 to obtain the exclusive amount; dividing by 11
extracts only the GST component. For example, $1,100 comprises $1,000 exclusive
and $100 GST. Mixed GST treatments need account-level reconciliation, so the
detector's 1.1 comparison cannot establish their basis.
See the [Moneysmart GST calculator](https://moneysmart.gov.au/work-and-tax/gst-calculator).

The raw export loads as it comes from Reports (observed on the Demo
Company (AU) Excel exports of the Profit and Loss and Balance Sheet,
5 September 2026, saved as CSV): 3 title rows, a blank row, then a
header whose account column is `Account` (column B on the Balance
Sheet). In its default period mode, the reader requires English year,
month/year or day/month/year headings, takes the first period column after
`Account` and ignores subsequent period columns. Export one period per file
when loading monthly actuals. Other headings are refused unless tracking
mode is explicitly selected below. Section rows, `Total <section>` subtotals
and the derived Gross Profit, Net Profit and Net Assets rows are dropped. A
`Total X` row is dropped only after an `X` heading (or `Less X`); any other row
starting `Total ` is refused, because it may be a posting account. A flat file
is refused when a row has more filled fields than the header (quote amounts
that contain commas), a filled row has no account, or a column is unnamed or
repeated.
Xero writes natural balances (expenses and liabilities positive); the
reader negates rows under expense, cost, liability and equity sections
so income and assets come out positive, matching the flat
`Code,Account,Amount` shape the fixtures use. Account codes appear only
when the report is set to show them, as `Sales (200)`, and are split
off. Save the workbook as CSV from Excel first: totals in
the `.xlsx` are formulas whose cached values are 0, which a reader relying
on those cached values would take at face value.

Xero's **Compare Region** export puts tracking options across columns.
On 17 December 2026 the heading was
`Account,Eastside,North,South,West Coast,Unassigned,Total`.
Confirm the source is a single-period P&L. Recalculate the workbook in
Excel before saving as CSV so the totals reflect the formulas.

```python
report = read_xero_report("data/xero_pl_regions.csv", tracking_comparison=True)
regional_accounts = report.by_tracking()
combined_accounts = report.by_account()
```

This mode normalises every option's posting accounts and maps `Unassigned`
to `(untracked)`. Reconcile every option and the combined total before use.
The default period mode remains separate: names such as `2026` could be a
year or a tracking option, so the CSV header cannot establish the mode.
With a final `Unassigned,Total` pair, the reader checks that each
row's options sum exactly to its total,
including subtotals and net profit. Supply a value for each amount.
Use zero for a known zero. The reader excludes the total from the options.
If all activity is unassigned, Xero can omit the named regions.
Exports without a total still work. Other `Total` headings, duplicate or
blank options, the reserved `(untracked)` label, malformed amounts and
incomplete posting rows are refused. Custom totals, renamed derived rows
and multi-category layouts are outside this format.

Existing flat `Code,Account,Amount,Tracking Option` files still load without
the flag. Their amounts must already be signed, with one row per posting
account and option and an empty option for unassigned amounts.

An empty report containing only derived totals is refused with `no rows parsed`.
Confirm the selected period and source completeness before treating it as a
zero-activity period; the reader does not create zero actuals from that error.

Untracked rows land under `(untracked)` - if the entity tracks
departments, any `(untracked)` balance on revenue or direct costs is a
mapping conversation, not a default to sweep under head office.

## Register and map

From the company root, persist the account totals before registration. Keep the original tracking export for department mapping:

```python
import csv
from pathlib import Path
from pyfpa.io.xero_au import read_xero_report

report = read_xero_report("data/xero_pl_jul2026.csv")
with Path("data/xero_pl_jul2026_accounts.csv").open("x", encoding="utf-8", newline="") as output:
    writer = csv.writer(output)
    writer.writerow(["Account", "Amount"])
    writer.writerows(sorted(report.by_account().items()))
```

```bash
python3 -m pyfpa.cli init <company-root> --business-name "<Name>"
python3 -m pyfpa.cli source-register <company-root> \
  --source-id xero-au --kind accounting_system \
  --location "data/xero_pl_jul2026_accounts.csv" \
  --entity "<Entity Pty Ltd>" --currency AUD \
  --period 2026-07 \
  --extraction-method "Account totals from data/xero_pl_jul2026.csv, GST-exclusive, tracking by Region"

python3 -m pyfpa.cli mapping-register <company-root> --source-id xero-au \
  --source-value "Sales - Domestic" --target revenue.domestic
python3 -m pyfpa.cli mapping-register <company-root> --source-id xero-au \
  --source-value "Sales - GST Free" --target revenue.gst_free \
  --rationale "No output GST; excluded from monthly_gst taxable share"
python3 -m pyfpa.cli mapping-register <company-root> --source-id xero-au \
  --source-value "Wages and Salaries" --target opex.wages
python3 -m pyfpa.cli mapping-register <company-root> --source-id xero-au \
  --source-value "Superannuation" --target opex.super \
  --rationale "Reconcile against pyfpa.au payroll_forecast SG line"
python3 -m pyfpa.cli mapping-register <company-root> --source-id xero-au \
  --source-value "Payroll Tax" --target opex.payroll_tax
python3 -m pyfpa.cli mapping-register <company-root> --source-id xero-au \
  --source-value "Workers Compensation" --target opex.workers_comp
# Balance-sheet clearing accounts feed the GST/PAYG cash bridge:
python3 -m pyfpa.cli mapping-register <company-root> --source-id xero-au \
  --source-value "GST" --target liability.gst_clearing
python3 -m pyfpa.cli mapping-register <company-root> --source-id xero-au \
  --source-value "PAYG Withholdings Payable" --target liability.payg
```

Ignore nothing silently: `Interest Income` either maps
(`revenue.other`) or gets an explicit ignored rule with rationale.

## Reconcile before modelling

```bash
python3 -m pyfpa.cli reconcile-source <company-root> --source-id xero-au \
  --account-column Account --amount-column Amount \
  --expected-json '<reviewed target-to-total JSON object>'
```

- Expected totals must come from an independently reviewed control, not a copy of the mapped totals. A target agrees when its variance is within `--abs-tolerance` (default `0.005`, so only sub-cent differences pass). Whole-dollar controls, such as BAS labels, rounded statements or Xero reports with decimals cleared, need `--abs-tolerance 0.5`. `--tolerance` adds a relative allowance as a fraction (`0.01` means 1%) and is off by default, because a relative allowance hides amounts cross-mapped between targets.
- Fails on missing expected totals, duplicate account names in the export, unmapped accounts, or
  out-of-tolerance totals. That is the point: unmapped is surfaced, not
  defaulted.
- **Tracking-split exports repeat account rows** (one per option), which
  `reconcile-source` reads as duplicates. Aggregate to one row per
  account with `report.by_account()` before reconciling (or export
  per-option columns). Keep the split file for department mapping; keep
  the aggregated file as the registered source.
- Reconcile P&L revenue with BAS G1 total sales for the same period, accounting
  for the declared GST basis, cash/accrual timing and classification differences.
  Reconcile GST on sales separately to 1A. G1 already includes GST-free sales;
  do not add them again. Record the reconciliation and explain differences.
  The [ATO BAS labels](https://softwaredevelopers.ato.gov.au/SimplerBAS) distinguish
  G1 total sales, 1A GST on sales and 1B GST on purchases.
- Payroll actuals versus `pyfpa.au.payroll_forecast`: wages, super and
  payroll tax lines each reconcile to the model's gross_wages,
  super_guarantee and payroll_tax columns for the same month.

## Compare a re-import

Use account codes as mapping keys when checking a replacement export. The
identity view preserves leading zeros, repeated display names and tracking
options. Missing codes or conflicting names for one code require review.

```python
from dataclasses import asdict
from pyfpa.io.xero_au import read_xero_report
from pyfpa.memory.reimport import compare_reimport

comparison = compare_reimport(
    read_xero_report("before.csv").account_identities(),
    read_xero_report("after.csv").account_identities(),
    previous_source=previous_source_record,
    current_source=current_source_record,
    mappings=current_mapping_registry,
    previous_mappings=previous_mapping_registry,
)
print(asdict(comparison))
```

Supply records for the same source, entity and currency. The result lists added,
missing and renamed codes, tracking changes, mapping changes, current unmapped
codes, deliberate ignores and source metadata changes. Omit `previous_mappings`
to check both exports against the current registry. Mapping changes cover codes
present in either export. The function compares
supplied objects and writes nothing. Review removed codes against the export's
scope: an omitted zero balance does not establish that an account was deleted.
Amounts and GST basis still need the existing reconciliation checks.

## Budget from the Xero API

`pyfpa.io.xero_budget.read_xero_budget` reads a Xero budget into one `XeroReport` per month, so a budget goes through
the same mapping, GST and reconciliation checks as an actuals export. It takes 2 JSON responses from Xero's Accounting
API, saved by the company connector (scope `accounting.budgets.read` for the first):

1. `GET /Budgets/{BudgetID}` with `DateFrom` and `DateTo`. Without them Xero returns 3 months; one request returns at
   most 24. Only a single-budget request returns budget lines.
2. `GET /Accounts` to look up each line's code, name and type by `AccountID`. Include archived accounts.

**Live check on 27 December 2026.** The Python and Rust readers read the saved replies for an `OVERALL` budget in
Xero's Australian Demo Company. Both matched the Budget Summary's net profit in all 10 months the API returned.

- Budget Manager returned a one-item `Budgets` list with `CreatedIn: BUDGETS_MANAGER`. Each balance had a numeric
  `Amount` only. Expenses were positive. The readers negate expenses and keep zero unsigned.
- Months came newest first. A saved zero came back as zero. The API omitted the first 2 requested months from
  every line even though the Budget Manager CSV showed zero for both. **Compare `budget.periods` with the requested
  months** before using the reports. The readers cannot infer missing months at either end. They return months in
  chronological order and reject gaps inside the range or months missing from only some lines.
- An archived account's line had no `AccountCode`. Its chart entry supplied the code. The CSV omitted that account
  and showed zeros for accounts with no budget line.

The readers also accept the single object in Xero's published examples. They reject multiple budgets, balances
with `UnitAmount`, balance-sheet accounts and unknown account types. See the Budgets, Accounts and Types and Codes
pages on developer.xero.com and the budget schemas in Xero's OpenAPI file (version 20.1.0, read 15 November 2026).

**Still unverified.** The Demo Company lacked the new Budgets tool, so the check did not cover its API responses
(`CreatedIn: XERO_ANALYTICS`), the GST basis of a budget seeded from actuals or a `TRACKING` budget.

Neither saved response states a GST basis for budget amounts. With a GST-exclusive control for
each month, such as last year's revenue for a budget seeded from actuals, `gst_inclusive` runs `detect_gst_inclusive`
month by month. It returns `True` if any month reads inclusive, `False` only when every month has a control and reads
exclusive, and `None` otherwise. It refuses a budget whose months disagree. Treat `None` as unresolved, as for exports:
only a `False` result lets the amounts feed `monthly_gst`. A `TRACKING` budget covers only its tracking options, so the
BAS timing needs an `OVERALL` budget.

```python
import csv
from pathlib import Path

import pandas as pd

from pyfpa.au.gst import bas_schedule, monthly_gst
from pyfpa.io.xero_budget import read_xero_budget

# Requested with DateFrom=2026-07-01 and DateTo=2026-09-30.
budget = read_xero_budget("data/xero_budget_2026q3.json", "data/xero_accounts.json")
if budget.periods != ("2026-07", "2026-08", "2026-09"):
    raise ValueError(f"budget holds {budget.periods}, not the months requested")
if budget.budget_type != "OVERALL":
    raise ValueError("BAS timing needs the whole entity's budget")
# One GST-exclusive revenue control per budget month.
if budget.gst_inclusive({"2026-07": 41_000.0, "2026-08": 43_500.0, "2026-09": 42_000.0}) is not False:
    raise ValueError("GST basis not shown exclusive; settle it before monthly_gst")

for period in budget.periods:  # one account-total file per month for reconcile-source
    with Path(f"data/xero_budget_{period}.csv").open("x", encoding="utf-8", newline="") as output:
        writer = csv.writer(output)
        writer.writerow(["Account", "Amount"])
        writer.writerows(sorted(budget.reports[period].by_account().items()))

months = pd.PeriodIndex(budget.periods, freq="M")
revenue = pd.Series([budget.reports[p].by_account()["Sales"] for p in budget.periods], index=months)
purchases = pd.Series([-budget.reports[p].by_account()["Purchases"] for p in budget.periods], index=months)
schedule = bas_schedule(monthly_gst(revenue, purchases)["net_gst"])
```

Register the monthly files as their own source (for example `xero-au-budget`, `--kind api`), map them as for actuals
and run `reconcile-source` against the totals in Xero's Budget Summary report for the same budget and month. The Xero
API terms in Connector below apply to budget data too.

Not supported, as read on 15 November 2026:

- New Budgets (early access) cannot export a budget, according to Xero Central's 'Export a budget' article. Whether
  its budgets appear in the Budgets endpoint is unconfirmed.
- The readers take saved API replies. Use the Budget Manager CSV as a cross-check only.
- Xero's official MCP server (`XeroAPI/xero-mcp-server` 0.0.18) has no budget tool. Its `list-accounts` tool returns
  text, not JSON.
- MYOB: the MYOB MCP connector (beta) lists no budget tool. MYOB documents the fields of the
  `GeneralLedger/AccountBudget` endpoint, one set of account budgets per financial year, but not how it relates to
  the named budgets in MYOB Business's Budget management, whose CSV export layout is described only in outline. No
  MYOB budget reader is provided.

## Connector

Only when recurring access is worth it. The connector's pulls are a source of
their own, so register them under a separate ID and repeat the mappings for it:

```bash
python3 -m pyfpa.cli source-register <company-root> \
  --source-id xero-au-api --kind api \
  --location "Xero API, P&L and balance sheet reports" \
  --entity "<Entity Pty Ltd>" --currency AUD \
  --period 2026-07 \
  --extraction-method "Monthly pull through the Xero API, GST-exclusive"
# Repeat each mapping-register command above with --source-id xero-au-api.
python3 -m pyfpa.cli connector-scaffold <company-root> --name xero-au \
  --source-id xero-au-api --description "Monthly Xero P&L + BS pull" \
  --auth-method host_environment --fixture data/xero_pl_jul2026.csv
python3 -m pyfpa.cli connector-validate <company-root> --name xero-au
```

The scaffolded connector runs in fixture mode as a contract test. Live
extraction (Xero API, OAuth 2.0 PKCE, token refresh) is implemented
separately per company with host-managed credentials; register the
tested recurring command with `entrypoint-register`.

Keeping API pulls under `xero-au-api` with `--kind api`, and reports exported
by hand under `xero-au` as `accounting_system`, means every source records
whether it came through the Xero API. Xero's
[Developer Platform terms](https://developer.xero.com/xero-developer-platform-terms-conditions)
(last updated 4 December 2025, applying from 2 March 2026 to developers
registered before 4 December 2025) treat data obtained through the API, raw or
processed, as API data. They limit it to the app's approved use case and bar
using it to train, fine-tune, adapt or enhance AI models, which they define to
include predictive analytics tools. `fpa-backtest-learn`, `fpa-research-loop`
and `fpa-portfolio-learn` change models, priors or skills from actuals, so
before they use an `api` Xero source the company owner confirms and records
under `.fpa/decisions/` that the current terms and the app's approved use case
have been checked, including the AI-model restriction. Portfolio learning
across clients also needs a check against the terms' restriction on
aggregating and supplying user data or API data to another app or third party.
This recipe does not decide whether a particular workflow falls within the
terms.

## Australian specifics to check every time

- **GST-inclusive exports**: confirm the report basis and use a reconciled
  control total. Treat `None` from the detector as unresolved.
- **Clearing accounts**: `GST`, `GST Clearing`, `PAYG Withholdings
  Payable` balances reconcile to the last lodged BAS and the next
  expected settlement in the 13-week model.
- **Wages timing**: Xero accrues wages on pay date; the cash model
  assumes same-month cash. Material for fortnightly payroll crossing
  month boundaries - note it, rarely model it.
- **Tracking categories**: confirm all revenue and COGS rows carry an
  option before relying on department forecasts.
