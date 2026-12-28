# OzFPA weekly and monthly cash forecasts

Use `au-fpa-pack` to find the lowest cash balance, the first week below
zero and every week below a facility buffer. Compare up to 8 alternatives
with the base forecast. The Rust library and command run offline without
Python. The Python package also provides the wider OzFPA workbench.

Run `au-fpa-pack cash13 cash13.yaml --scenarios scenarios.yaml`. Omit
`--scenarios` for the base case alone. The command writes JSON to standard
output. The `weekly` rows describe the base forecast. The `scenarios` rows
give the closing balance, trough and breach weeks for each case.

For example, save this as `cash13.yaml`.

```yaml
opening_cash: 800
weeks: 3
facility_limit: 250
headroom_buffer: 100
receipts:
  - {name: Sales, amount: 600, start_week: 2}
disbursements:
  - {name: Rent, amount: 400, start_week: 1, recurrence: weekly}
```

Save the change as `scenarios.yaml`.

```yaml
scenarios:
  - name: Late payment
    receipts:
      - {name: Sales, delay_weeks: 2}
```

The base closes at 200. The delayed receipt falls outside the forecast.
That case closes at −400 and first breaches the buffer in week 3.

Weeks start at 1. The default horizon is 13 weeks and the range is 1 to 52.
Amounts are non-negative magnitudes on the appropriate side. Use `once`
(the default), `weekly`, `biweekly`, `monthly` or `quarterly`. For calendar
flows set `window_start` on the forecast and `anchor_date` on the flow, both
as YYYY-MM-DD. A short month clips the day for that occurrence only.
`end_week` is inclusive.

A scenario may override `opening_cash`, change a named flow by
`amount_factor` or `delay_weeks`, supply new flows in `add_receipts` or
`add_disbursements`, or map week numbers to `extra_receipts` or
`extra_payments`. Changes apply to every matching base flow on that side.
The facility adds capacity without changing cash. Breaches use a strict
less-than comparison. Projections follow the Python model's floating point
arithmetic without rounding each week to cents.

Use `au-fpa-pack cash13-decisions cash13.yaml --scenarios scenarios.yaml`
to see the changed assumptions, change in closing cash and one-off receipts
outside the window. The delayed 600 receipt above remains due in week 4.
`au-fpa-pack opening-buffer cash13.yaml --floor 0` reruns the base case with
the extra opening balance needed to reach the floor. The test covers weekly
closing balances only. Check the rerun before relying on a rounded display.
No borrowing or funding approval is assumed.

### Reuse weekly inputs in Rust

Read the YAML once with `load_cash13_config` and pass the returned `Config`
to `cash13_from_config`. To inspect a single case, pass the configuration
and one named YAML mapping to `apply_scenario`. It returns separate inputs
that you can forecast, revise again or save. It keeps delayed flows beyond
the window and refuses a delay that cannot fit in a week number or date.
Use `expand_flow` to check the amounts from one receipt or payment.

Use YAML numbers for `opening_cash`, `facility_limit` and `headroom_buffer`,
an integer for `weeks` and a date such as `2026-07-01` for `window_start`.
Python 0.12.1 converts some other inputs, including `true` to one week.
Both Rust entry points reject booleans and quoted numbers in numeric fields.
Use a date without a time. Rust rejects timestamps and numeric epoch values.

A named change affects every matching flow on that side. The first
application names extra amounts `extra receipt week N` or `extra payment
week N`. A later change to that name also affects any original flow with
the same name. Give flows distinct names to adjust them separately.

Only the weekly comparison takes a `scenarios:` list. The change below
uses the earlier example and puts the Sales receipt in week 4.

```rust
let base = au_fpa_pack::load_cash13_config(&std::fs::read_to_string("cash13.yaml")?)?;
let change = "name: Later\nreceipts: [{name: Sales, delay_weeks: 2}]";
let later = au_fpa_pack::apply_scenario(&base, change)?;
let forecast = au_fpa_pack::cash13_from_config(&later, None)?;
assert_eq!(forecast.weekly[2].ending_cash, -400.0);
assert_eq!(base.receipts[0].start_week, 2);
```

## Export the weekly forecast

```text
au-fpa-pack cash13-workbook cash13.yaml cash13.xlsx --scenarios scenarios.yaml
```

An existing workbook is refused. Add `--overwrite` to replace it.

The workbook always includes Forecast. Supplying a scenarios file adds
Scenarios, even when the file contains only an empty list. Scenario labels
are text, missing breach weeks are blank and week lists appear in order.
The JSON receipt gives the saved path, closing cash, runway and any requested
scenarios. It records the resolved output path as UTF-8.

The exporter validates both inputs before creating output directories.
It checks the completed workbook before replacing the destination and
rejects output paths that identify either input file. Use
`cash13_workbook` for file inputs and `cash13_to_excel` for YAML in memory.

## Brief the board on a monthly forecast

Pass the table from `cashflow_from_config` to `to_briefing_md`. The report
sums revenue, EBITDA and net income before rounding. It takes ending cash
from the last month. To include the trough and weeks below zero, pass a
weekly scenario or a saved `Cash13Runway` as the third argument.

```rust
let months = au_fpa_pack::cashflow_from_config(&entity_yaml)?;
let weekly = au_fpa_pack::cash13(&weekly_yaml, None)?;
let runway = (&weekly.scenarios[0]).into();
let report = au_fpa_pack::to_briefing_md(&months, Some("June review"), Some(runway))?;
au_fpa_pack::forecast_to_excel(&months, "review.xlsx", Some(&weekly.scenarios))?;
```

The Excel file uses month and column key order. Each month needs the
same set of columns. A month appears as its first day, and labels such as
`=1+2` stay text. Excel numeric cells use floating point. Keep long account
identifiers as text. The Markdown report retains exact integer amounts.

For a scorecard without a workspace, pass period labels and optional
scores to `render_scorecard`. It skips unscored periods. For example,
`persistent_miss(&errors, 3, 0.05)` tests whether the last 3 errors
were all above 5% or all below −5%. Use `magnitude_cap(old, proposed, 0.25)`
to limit a revision to 25% on either side of the old value. A zero base
leaves the proposal unchanged.

## Derive a weekly forecast from Xero exports

```text
au-fpa-pack cash13-from-export --balance-sheet balance.csv --balance-sheet-date 2026-09-30 --bank-account 090 --window-start 2026-10-01 --receivables aged-receivables.csv --payables aged-payables.csv --bas-account 820 --out cash13.yaml
au-fpa-pack cash13-workbook cash13.yaml cash13.xlsx
```

Supply a flat or report-style Xero balance sheet for the day before
`--window-start`. Flat files require `--balance-sheet-date`. For a report,
the first amount heading must give a full date. A date in the title or on
the command line must agree. The receipt records the source of the date.
Repeat `--bank-account` and `--bas-account` to select
accounts by code or name. Aged receivables and payables are optional.
Overdue items fall in week 1. Items after the 13-week window are listed
in the assumptions and left out of the forecast. Use `--weeks` to set a
different window of 1 to 52 weeks.

With BAS accounts, the default is a quarter-end balance sheet and the
original quarterly due date. Set `--bas-cycle monthly` for a month-end
balance sheet. The other quarterly lodgment channels are `online` and
`agent`. For a monthly December agent date, pass `--lodgment-channel agent`
with `--december-agent-date`. A refund is a receipt.

Use `--paygw-account 826 --paygw-withholder small` to schedule opening
PAYG withholding separately. Repeat `--paygw-account` for more accounts.
The small and medium withholder rules assume the balance covers the
current period without arrears. Use `--deferred-bas-payer` only for
eligible quarterly payers. An account selected for BAS cannot also
appear in PAYG withholding, even under a different code or name.

The command writes a new YAML file and returns a JSON receipt with the
opening cash, totals and assumptions. It requires an existing parent and
refuses to overwrite a file. Relative paths use the current directory.
The optional `ROOT` identifies the workspace in the receipt.
Use `cash13_config_from_exports` for the defaults. Pass `Cash13TaxOptions`
to `cash13_config_from_exports_with_tax` to set the cycle, channel and
withholding accounts. The workbook server accepts the same options as
`bas_cycle`, `lodgment_channel`, `december_agent_date`, `paygw_accounts`,
`paygw_withholder` and `deferred_bas_payer` inside `export`.

### Add payment history and recurring payments

To estimate collection dates, pass `--paid-invoices invoices.csv` and
`--paid-receipts receipts.csv` together with `--receivables open.csv`.
Add an invoice date to each open item. The history files take ISO dates
and the following headings.

| File | CSV headings |
|---|---|
| Paid invoices | `invoice,customer,issued_on,due_on,amount` |
| Receipts | `invoice,received_on,amount` |

Each fully paid invoice counts once. The final instalment must precede
the window for that invoice to inform the estimate. The receipt reports
excluded clearances, forecasts beyond the window and due-date fallbacks.

Use `--payroll wages.yaml` and `--loans loans.yaml` for recurring payments.
Each file contains a list. A payroll entry can look like this.

```yaml
- name: Workshop
  net_wages: 1800
  super_guarantee: 240
  payg_withholding: 200
  cadence: biweekly
  first_payday: '2026-10-02'
```

Supply `--paygw-withholder` for scheduled withholding. Opening withholding
stays separate. Super from an earlier payday can still leave the bank
during the window. Check the assumed clearing time and keep those
payments out of aged payables.

For a monthly loan, an example entry is
`{name: Plant, amount: 500, recurrence: monthly, first_payment_date: '2026-10-31'}`.
The next 2 payments fall on 30 November and 31 December. Include overdue
instalments from before the window in aged payables. Exclude future
instalments already in the schedule.

In `cash13_workbook` supply `payroll` and `loans` as arrays of objects
inside `export`. The `paid_invoices` and `paid_receipts` paths are relative
to the server folder. Rust callers can pass `Cash13ExportFiles` to
`cash13_config_from_export_files` and read `full_receipt()`. The existing
`receipt()` keeps its original fields.

## Reconcile cash plans

From the OzFPA source checkout, build the command with `cargo build --locked`.
These examples use fictional inputs. Each prints JSON on success. A failed
check reports an error and leaves the input files unchanged.

```powershell
$run = '.\target\debug\au-fpa-pack.exe'
$data = '.\examples\lumbridge-services\models\generated'
& $run invoice-cash "$data\invoice-book.json"
& $run revenue-bridge "$data\revenue-bridge.json"
& $run supplier-cash .\examples\creditor-cash\example.json
& $run restricted-cash .\examples\restricted-cash\example.json
& $run quarter-close .\examples\quarter-close\case.json --archive .\quarter.zip
```

Use a new archive path. Omit `--archive` to return the 4 month-end
workpapers without writing files. With it, the ZIP also holds trial
balances, subledgers, forecasts, 3 scores and a summary with source and
snapshot hashes. The forecast covers known invoices only.

| Command | What to check |
| --- | --- |
| `invoice-cash` | Reconcile the signed book to the ledger. A credit needs an explicit invoice link. The example collects $5,500 once. |
| `supplier-cash` | Review each approved payment against its supplier and outstanding balance. The example schedules $3,500. No payment is made. |
| `restricted-cash` | Compare the $83,000 closing bank balance with $13,000 available after restrictions. |
| `revenue-bridge` | Compare comparable units and prices with 2 independent ledger totals. The example leaves −$50 unexplained. Check each period even when the residual is zero. |

The invoice and supplier commands stop if a linked credit is disputed or
would leave less cash than the disputed balance. Resolve the allocation
before including the invoice in a cash plan.

For a separately prepared job pack, run `au-fpa-pack project-cash PACK`.
Keep `job-to-cash.json` beside `cash-assumptions.csv`. The command checks the
CSV digest and distinguishes retention from collections inside the window.
For grant evidence, run `au-fpa-pack grant-cash WORKPAPER.json --workpaper-sha256 SHA256 --plan PLAN.json`.
Use the digest from the trusted producer. The allocation rows must add up
to the allocated total, including unapproved items. Review the dated low point as
well as the closing allocation. Same-day net flows cannot show intraday risk.

## Read saved Xero reports and budgets

`xero-report` reads a P&L or balance-sheet CSV. It emits posting rows, account
totals, tracking totals and the period heading as JSON. The default reads
the first period in a report-style export. The heading is empty for flat
files and tracking comparisons. For a standard P&L exported with an amount column per
tracking option, use `--tracking-comparison`. With a final
`Unassigned,Total` pair, the reader checks the sum on each row and excludes
the total from the options. Recalculate formulas before saving as CSV.
Flat CSVs take their options
from the `Tracking Option` column. Quote amounts containing thousands
commas and include an account on every populated posting line.

```powershell
au-fpa-pack xero-report .\profit-and-loss.csv --tracking-comparison
au-fpa-pack xero-report .\profit-and-loss.csv --gst-exclusive-control 111000.00
au-fpa-pack xero-budget .\budget.json .\accounts.json --controls .\controls.json
```

Use `--gst-exclusive-control` with an independently reconciled, positive
revenue total for the same period, accounts and accounting basis. Enter the
amount without currency symbols or thousands separators. You can combine it
with `--tracking-comparison`. The command checks the tracking totals first.

Only a request with this option includes `gst_inclusive`. A value of `false`
means the selected positive income is within 1% of the control. A value of
`true` means it is within 1% of 1.1 times the control. Both comparisons use
a strict limit. A value of `null` leaves the basis unresolved. Confirm the
export settings and reconcile mixed GST treatments separately. The command
leaves the amounts unchanged.

`xero-budget` reads a saved single-budget response and the saved chart of
accounts. It returns one report per month with expenses in the same sign
convention as `xero-report`. The optional controls file maps each month to
its known GST-exclusive revenue, for example `{"2026-08":1000.0}`. The
receipt's `gst_inclusive` field is `null` when the basis is undetermined.
If the supplied monthly controls indicate mixed bases, the command returns
an error.

## Compare two saved Xero exports

`au-fpa-pack xero-reimport .\comparison.json` compares account codes, display
names, tracking options, mapping rules and source metadata. An account absent
from the new file may still exist in the chart. The command reads both CSVs
and the comparison file without updating either export or any registry.

```json
{
  "previous": {
    "report": "before.csv",
    "source": {
      "source_id": "xero", "kind": "local_file", "location": "before.csv",
      "entity": "Warehouse", "currency": "AUD", "extraction_method": "CSV export"
    }
  },
  "current": {
    "report": "after.csv",
    "source": {
      "source_id": "xero", "kind": "local_file", "location": "after.csv",
      "entity": "Warehouse", "currency": "AUD", "extraction_method": "CSV export"
    }
  },
  "mappings": [
    {"source_id": "xero", "source_value": "0200", "target": "sales"}
  ]
}
```

Relative report paths resolve beside the comparison file. Each export can
set `tracking_comparison` to `true` for an explicit P&L tracking export.
Supply `previous_mappings` to detect mapping changes. By default the
comparison uses the current mappings for both exports.

## Serve the tools over MCP

```text
au-fpa-pack mcp-serve WORKSPACE
```

Point an MCP client at this command. It reads and writes newline-delimited
JSON-RPC over standard input and output. It supports discovery for the
2026-07-28 protocol and initialization for the 4 older revisions listed
by discovery.

`cash13_workbook` reads a weekly YAML file, optionally with scenarios, and
writes an Excel workbook. Supply `export` to derive a new YAML file from Xero
exports in the same request. `variance_summary` compares supplied model and
actual amounts in actuals order.
Unknown arguments return a tool error before any workbook is written.

Use paths relative to the workspace. The server holds the workspace open
for the session and checks file identities before replacing a workbook.
It prepares and verifies the workbook before publishing derived YAML
and removes that YAML if workbook publication fails. An existing workbook
is refused unless you pass `overwrite: true`. On Linux and macOS, derived YAML
and a workbook written without `overwrite` require a filesystem that supports
hard links for exclusive publication. Windows uses an exclusive rename instead.
On Windows, staged files inherit the destination directory's permissions.
The request limit is 8 MiB per line.

## Inspect workspace data

Run `au-fpa-pack inspect-data WORKSPACE --max-files 500` to list likely
financial and operating data. The inventory describes regular file sizes and
classifies candidates by filename. It visits files before sorted
subdirectories, skips hidden paths and skips links that leave the selected
directory. The response says when the file limit has truncated the list.

On Windows, use a workspace on a drive such as `C:\Reports`. The directory
reader drops the Windows verbatim prefix when it lists files. Rust checks
that the resulting path still identifies the selected folder. It refuses
UNC roots, reserved device names and folders whose names would lose a
trailing dot or space. The inventory skips such entries inside the workspace.
An output manifest must account for the whole folder. If an entry cannot
be identified safely, the command stops before writing the manifest.

Run `au-fpa-pack source-profile WORKSPACE --file FILE` for column names,
row counts, missing values and duplicate rows from CSV, TSV, XLS, XLSM or
XLSX. The command accepts absolute file paths and uses the first worksheet
in an Excel workbook. Both commands report JSON and leave the data files
untouched. The Rust library entry points are `inspect_data_files` and
`profile_table`.

The profile counts a row as a duplicate when its parsed values match a
previous row across all columns. For example, `01` and `1` match in a numeric
CSV column. Adding a text label to that column can make them distinct.
When comparing exports, preserve the original file format and cell types.

## Initialise a workspace and register data

```text
au-fpa-pack init WORKSPACE --business-name "Example Company"
au-fpa-pack status WORKSPACE
au-fpa-pack intake-next WORKSPACE --limit 2
au-fpa-pack intake-record WORKSPACE --key business_model --answer "Bookkeeping services" --source-type user --source "Intake call"
au-fpa-pack entrypoint-register WORKSPACE --name weekly --kind forecast --description "Build weekly cash" --command-json '["au-fpa-pack","cash13","weekly.yaml"]' --input weekly.yaml
au-fpa-pack entrypoint-list WORKSPACE --kind forecast
au-fpa-pack source-register WORKSPACE --source-id ledger --kind local_file --location accounts.csv --entity Example --currency AUD --extraction-method "Manual export"
au-fpa-pack mapping-register WORKSPACE --source-id ledger --source-value Sales --target revenue
au-fpa-pack source-list WORKSPACE
au-fpa-pack mapping-list WORKSPACE --source-id ledger
```

Initialisation fills missing workspace files and retains existing ones.
`intake-next` lists unresolved questions in the next topic. `intake-record`
stores the answer and its sources in `.fpa/intake.md` and retains any Markdown
notes. A user answer confirms the fact. Conflicting evidence stays in the file
for the next confirmation round.

Registration saves provenance and exact mapping rules. Source locations
are metadata. Registration requires `--overwrite` to replace a record.
A mapping marked `ignored` requires a rationale. Direct callers of
`reconcile_account_table` and `flat_actuals_table` can pass `MappingRule`
values without saving a registry. For the selected source, both functions
trim account and target names and refuse duplicate accounts, unknown
statuses, missing targets and unexplained exclusions.

`entrypoint-register` records a command and its declared file paths in
`.fpa/models/entrypoints.yaml`. `entrypoint-list` returns saved commands and
can filter by kind.

The Rust commands and updated Python commands share `.fpa/.registry.lock`
for complete intake and registry writes. Keep the lock file in place whilst
the workspace is in use. Schedule writes by older Python releases separately.
On Unix, seeding requires hard-link support. Python on Windows can time out
waiting for a busy workspace lock.
The library entry point is `CompanyWorkspace`.

## Review workspace corrections and experiments

```sh
au-fpa-pack correction-record WORKSPACE --slug rent --type structural --target rent --date 2026-12-02 --notes "Separate warehouse rent"
au-fpa-pack correction-list WORKSPACE --status open
au-fpa-pack experiment-record WORKSPACE proposal.yaml
au-fpa-pack experiment-list WORKSPACE --status proposed
au-fpa-pack scorecard-render WORKSPACE
au-fpa-pack context-pack WORKSPACE --task "review warehouse rent" --category corrections --limit 4
```

Recording a correction creates a new Markdown record under `.fpa/corrections`.
The optional `--override-path` and finite `--override-value` belong together.
Existing correction files are preserved.

`experiment-record` validates the experiment and returns the saved path as a
JSON string. For example, save this proposal as `proposal.yaml`.

```yaml
slug: collections
created: '2026-12-17'
status: proposed
hypothesis: December receipts moved because one invoice settled late.
training_periods: ['2025-07', '2026-06']
holdout_periods: ['2026-12']
```

The command creates `.fpa/experiments/collections.experiment.yaml`. To replace
an existing record, supply the complete revised document and `--overwrite`.
Recording a decision leaves the active model unchanged. The writer and reader
apply the same checks to evidence, decisions and results.

The scorecard replaces `.fpa/scorecard.md` after validating
every saved snapshot. Context packs rank matching memory files and return their
source paths without saving an index.

For repeated searches, Rust callers can build the index once and reuse it.

```rust
use au_fpa_pack::{build_context_pack, build_memory_index};
use std::{num::NonZeroUsize, path::Path};

fn review(memory: &Path) -> Result<Vec<String>, String> {
    let index = build_memory_index(memory)?;
    let limit = NonZeroUsize::new(4).unwrap();
    Ok(["warehouse rent", "customer collections"].map(|task| {
        build_context_pack(&index, task, &[], limit)
    }).into())
}
```

Pass the `.fpa` directory to `review`. Use `search_memory` to get individual
hits and `render_context_pack` to format them. To share a snapshot with
Python, use `save_memory_index` and `load_memory_index` with `.fpa/index.yaml`.
The snapshot contains full document text. Keep it private and rebuild it
whenever the workspace changes.

## Evaluate research epochs and record model promotions

```sh
au-fpa-pack research-objective WORKSPACE
au-fpa-pack research-objective WORKSPACE --replace objective.yaml
au-fpa-pack research-evaluate WORKSPACE evidence.yaml
au-fpa-pack research-epoch-record WORKSPACE epoch.yaml
au-fpa-pack research-epoch-list WORKSPACE
au-fpa-pack model-registry WORKSPACE
au-fpa-pack model-register WORKSPACE candidate.yaml
au-fpa-pack model-promote WORKSPACE warehouse-test approval.yaml
```

Supply `champion_metrics`, `challenger_metrics` and `checks` in the evidence
file. Add `champion_complexity` and `challenger_complexity` when the objective
charges for additional complexity. Store the returned evaluation in the epoch
alongside its model IDs, checks and training and holdout periods. Use
`--overwrite` when updating an unpromoted epoch. The candidate's
`source_epoch` must identify the proposed epoch.

Record the human decision with `challenger_id`, `approved_by`, `approved_at`
and optional `notes` in the approval file. Promotion checks the current
champion and challenger, recomputes eligibility and records the decision
before switching the champion and marking the epoch promoted. The native
updates hold the workspace lock and retain the former champion in history.
Schedule direct Python research file writes apart from native writes.

To inspect a copy without opening a workspace, pass file paths to
`load_research_objective`, `load_epoch` and `load_model_registry`. Pass the
research directory to `load_epochs` to read `*.epoch.yaml` files in filename
order. It validates each file before reading the next. A missing directory
returns an empty list. A missing registry returns the default registry,
but an existing empty or invalid file returns an error. Use the
`CompanyWorkspace` methods for live records so reads share the workspace lock.

## Capture and score forecast snapshots

```sh
au-fpa-pack snapshot-capture WORKSPACE october forecast.yaml
au-fpa-pack snapshot-score WORKSPACE october actuals.yaml
au-fpa-pack scorecard-render WORKSPACE
```

The capture input contains `label` and `created` as strings, and
`assumptions` as the monthly entity configuration. Supply
`forecast_by_month` to capture an existing forecast. Its YYYY-MM keys must
match the configured start month and horizon. Omit the table to run the
native cash forecast. Optional `score_lines` select the saved predictions
and default to ending cash, EBITDA, revenue and gross margin.

The score input contains either an `actuals` map of aggregate amounts or
`actuals_by_month` with the same month keys as the snapshot. Monthly flows
are summed, ending cash uses the last month's balance and gross margin is
total gross profit divided by total revenue. Supply explicit `weights` to
score custom lines or a subset of the defaults. A zero weight disables a line.

The commands save `.fpa/forecasts/SLUG.snapshot.yaml` with the workspace
lock held. An existing snapshot can be recaptured with `--overwrite` and
an existing score can be replaced with the same flag on `snapshot-score`.
Scoring uses the saved predictions and records actual signs for later recovery.

## Recover snapshot actuals and evaluate portfolio priors

```sh
au-fpa-pack snapshot-best WORKSPACE
au-fpa-pack snapshot-recover WORKSPACE/.fpa/forecasts/october.snapshot.yaml
au-fpa-pack portfolio-mine portfolio.yaml services --min-support 3 --dispersion-max 0.15
au-fpa-pack portfolio-validate portfolio.yaml services working_capital.dso_days --tolerance 0.01
au-fpa-pack portfolio-skills portfolio.yaml services --min-support 3
au-fpa-pack portfolio-library LIBRARY
au-fpa-pack portfolio-approval-record LIBRARY APPROVAL.yaml
au-fpa-pack portfolio-approval-load LIBRARY DIGEST
au-fpa-pack portfolio-seed LIBRARY services entity.yaml WORKSPACE --seeded-at 2026-12-18T00:00:00Z
au-fpa-pack portfolio-withdraw LIBRARY DIGEST
```

`snapshot-best` returns the filename, label, creation field and fitness of
the lowest non-negative scored snapshot, with filename order breaking ties.
It returns JSON null when there is no qualifying snapshot. Use
`snapshot-recover` to invert the stored errors for its scored lines. Recovery
uses saved actual signs and refuses ambiguous legacy scores, missing lines
and cases where rounding has erased the actual.

Use the existing portfolio manifest with a `library` field and a `clients`
list of `path` and `type` entries. Relative paths use the current directory.
`~` expands to the current user's home. Each client path must name a root.
Discovery checks for repeated
workspaces across all business types and reads records for the selected type.
The prior command selects tightly clustered assumptions using the median and
the population coefficient of variation. The first applied correction for
an exact driver path overrides the snapshot value. Generated skills qualify
when the same name meets the support count and its `SKILL.md` bytes agree.

Discovery reads workspace records and returns local candidate receipts with
contributing paths. Workspace records and generated skill paths must be
regular files or directories without links inside the chosen root.
Skill receipts include the SHA-256 of the agreed `SKILL.md` bytes. Check it
against the file before using the receipt's source path later.
Validation reforecasts each usable client with the median driver value from
its peers of the same business type. For indexed and wildcard drivers, each
fold supplies its value from an applied correction with that exact path.
Validation scores the new forecast against the recovered actuals, then
compares the mean increase in weighted error to the tolerance (default 0).
The result includes the total and refused fold counts, the mean delta and
whether the check passed. An unscorable fold gives a null mean and a failed
result whilst the other folds are still scored. Use `portfolio-approval-record`,
`portfolio-approval-load`, `portfolio-library`, `portfolio-seed` and
`portfolio-withdraw` (or the Rust library functions in `au_fpa_pack`) for
attested validation, practitioner-approved promotion, seeding and withdrawal.

## Reconcile a registered source

```text
au-fpa-pack reconcile-source WORKSPACE --source-id ledger --expected-json '{"revenue":1750}'
au-fpa-pack reconcile-source WORKSPACE --source-id ledger --file months.csv --period-column Period
```

The command reads a CSV from the source registry or from `--file`, applies the
registered mappings and reports discrepancies. Control totals use `--expected-json`
and an absolute tolerance of half a cent by default. The monthly command gives
each mapped target a value for each month and reports repeated account months
and gaps in the date range. Both modes report unmapped and deliberately ignored
accounts. Reconciliation reads the workspace and CSV without changing them.

Single-period controls use the decimal amounts in the CSV. A difference
of exactly half a cent passes at the default tolerance. For example,
10,000,000.005 passes against 10,000,000. A larger difference fails unless
you allow it. A zero tolerance requires equality. With a relative tolerance,
either limit can pass.

Supply expected totals and tolerances that fit a floating point number.
The check uses the closest shortest decimal spelling that parses back to
the same value. Ties go to an even last digit. For example, a control of
1000000000000000.25 is compared as 1000000000000000.2 in both languages.
The check cannot restore digits lost when reading a control. Even a posting that
displays as zero counts towards an exact control. To bound memory use, the
ledger reader refuses a nonzero posting that underflows to zero with an
exponent below −1,024. A short field with a much larger exponent could
otherwise require an enormous denominator.

Both monthly and single-period ledger totals use the original decimals.
Balances, combined totals and variances round separately for display as
floating point numbers. Adding or subtracting the displayed balances can
therefore give a different answer. Use `within_tolerance` for each target
and `passed` for the whole reconciliation.

## Scaffold and validate a connector

```sh
au-fpa-pack connector-scaffold WORKSPACE --name ledger --source-id ledger --description "Monthly actuals" --auth-method none --fixture redacted.csv
au-fpa-pack connector-list WORKSPACE --source-id ledger
au-fpa-pack connector-validate WORKSPACE --name ledger
```

Register a source and its mappings first. Scaffolding saves the redacted CSV,
its expected mapped totals and the editable companion files. Use
`--overwrite` to replace an existing bundle. Validation uses the built-in CSV
adapter and reports changes against the saved totals.

Scaffolding runs that check before installing the bundle. A large balance
can lose more than half a cent when stored in the manifest. If the saved
control fails, the command refuses the new bundle and keeps the previous
one intact. Use a smaller synthetic fixture that preserves the amounts you
need to test.

## Render onboarding documents and inspect workspace health

```sh
au-fpa-pack doctor WORKSPACE
au-fpa-pack onboarding-render WORKSPACE --proposal-summary "Review the monthly warehouse forecast" --validation-check "Tie to the ledger"
```

Doctor reads the saved workspace contracts and returns each check in the
receipt. Onboarding requires completed intake. The first render can replace
the seeded business profile. An existing proposal or edited profile requires
`--overwrite`. The architecture proposal records the approval decision for
the next stage.

## Estimate when customers will pay

Run `au-fpa-pack predicted-receipts receipts.yaml` using the packaged
`rust/receipts.yaml` example. The library function is `predicted_receipts`.
Supply the window start, its length in weeks, paid invoices, their receipts
and open invoices. Each invoice needs an ID, customer, issue date and amount.
Use the amount still owed for open invoices. Each historical receipt needs
its invoice ID, payment date and amount.

Supply fully paid invoices in the history. The last instalment sets
the payment date. Only invoices cleared before `window_start` count.
An invoice cleared on or after that date may still be open in the forecast.
The result gives the `paid_history_cutoff`, `eligible_paid_count` and
`excluded_future_clearances`.

Without `due_on` in the paid history, the model considers payments that
took at least as long as the open invoice's current age. It uses the
customer's median if there are at least 6 observations, then tries the
pool across customers. With fewer than 6 it leaves the date and week empty.

To forecast from payment terms, supply `due_on` on every paid and open
invoice. The model uses the same sample rule for `days_late`, counting
only payments at least as late as the open invoice's `days_overdue`.
Negative values mean early payment or time remaining before the due date.
With fewer than 6 observations, the invoice falls due on its stated date
or in week 1 if overdue. The row records `insufficient_conditional_history`.
A date after the last week remains visible and contributes no cash.

The example places A in week 2 and B in week 3. C stays open without an
estimate. Keep all `receivables` for the next forecast. Append the returned
`receipts` to any scheduled receipts exactly once. The estimate describes
past behaviour. It cannot guarantee payment.

## Score closed weeks

Run `au-fpa-pack weekly-actuals-score score.yaml` using `rust/score.yaml`
or call `weekly_actuals_score`. Supply the original `forecast` and the
`actuals_by_week` entries described below. The score compares the forecast
as it stood before the actuals arrived.

The default `score_lines` are `ending_cash`, `receipts` and `disbursements`.
Their relative weights are 0.4, 1 and 1. You can select lines and supply
your own `weights` mapping. A weight of zero disables a line. To include
`net_cash` or `headroom`, supply those observations explicitly. Headroom
also requires a forecast facility.

Each signed error divides forecast less actual by the absolute actual.
The `fitness` value is the weighted mean of the absolute errors. Lower is
better. The combined score uses the final ending cash and sums every other
selected line, including headroom, following the Python scoring convention.
An active line needs a nonzero actual in each week and in the combined
period. A missing week, a balance that fails to reconcile or an undefined
score stops the whole calculation.

Write whole amounts as integers when the source gives integers. After the
first close, reconciliation keeps integer additions and subtractions exact
until a decimal operand enters the calculation. The opening forecast balance
and the scores use floating point. When all active weights are integers, the
score divides them by their exact total before rounding. Use a consistent
numeric type for weights. Mixing large integers with decimals can change
the last bit between Windows and Linux, as it does in Python 3.14.

## Build a monthly cash forecast

Run `au-fpa-pack cashflow rust/model.yaml` from the checkout or pass an
entity YAML document to `cashflow_from_config`. The command writes a JSON
table keyed by month. Each row takes revenue through costs, interest,
tax, working capital, capital spending and principal payments to closing
cash. Use the table as `forecast_by_month` when scoring.

Give the entity a name, a start month, a tax rate, at least one sales
channel and working capital assumptions. The horizon defaults to 12 months
and can range from 1 to 120. For example, the following shop sells evenly
throughout the year. It collects after 15 days on the model's 30-day basis.

```yaml
name: Canal Books
start_month: 2026-07
tax_rate: 0.25
channels:
  - name: Sales
    annual_revenue: 14400
    seasonality: [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]
    cogs_pct: 0.4
working_capital: {dso_days: 15, dpo_days: 15, dio_days: 0}
opening_balances: {cash: 1000}
```

The fuller example in `rust/model.yaml` includes expenses, equipment debt
and a credit facility. Its first closing balance is 745.625 in the model's
unrounded units. Run `au-fpa-pack cashflow rust/model.yaml --delay 2026-07 2026-09 120`
to move a receipt of 120 from July to September. July closes at 625.625
and the income statement is unchanged. In Rust call `apply_receipt_delay`
on the base table. Both months must fall within the forecast.

Run `au-fpa-pack collection-profile rust/profile.yaml` to measure the
share collected in each calendar month after issue. The library function
is `collection_profile_from_history`. Supply paid invoices with their ID,
issue date and amount, and each receipt with its invoice ID, date and
amount. Use the same ID type on both sides. The example returns
`[0.0625, 0.1875, 0.0, 0.75]`. Each instalment counts when it arrives.
Choose an issue period old enough for every invoice to have settled.
Omitting invoices still open can make collections look faster.

For collections by lag, replace `dso_days` with `collection_profile`.
The first share arrives in the month of sale. Supply
`opening_ar_collection_profile` for any opening receivables. If some sales
will go unpaid, multiply the measured shares by `1 - bad_debt_share`
and specify `bad_debt_share` and `write_off_after_months`.
For inventory that carries forward when sales fall, set `inventory_basis`
to `replenishment`. The model checks the order and closing stock against
the target and reconciles each purchase with cost of sales plus the
increase in stock. It uses the actual purchase when
checking payments. The model rejects negative receipts, purchases or
supplier payments. Scheduled receipts must also match revenue less bad
debts and the increase in net receivables. For a collection profile, the
base forecast also checks operating and closing cash directly against
collections and payments. It carries small differences forward when
checking closing cash. These checks allow $0.000001 for rounding. At
large balances, rounding alone can exceed that tolerance.

The tax rate is an input. The default approximation uses opening losses
against profitable months and pays the resulting expense each month.
For an income year provision, start in July and supply `income_tax`.
The provision can reverse within the year. Cash then follows only the
`payments` mapping by month, including negative refunds. If a forecast
loss could reduce a later year's tax, specify `forecast_losses_deductible`.
The model uses pre-tax income as a proxy and does not decide eligibility.

## Inspect the schedules and statements

Run `au-fpa-pack schedules rust/model.yaml` to see sales and cost of goods
sold by channel, expenses by line, debt service and working capital. Each
table has one row per month. The working capital table includes forecast
orders under replenishment. When bad debts apply it also shows receipts,
write-offs, gross debtors and the allowance. The library entry point is
`schedules_from_config`.

For a single schedule, use `revenue_from_config` or `debt_from_config`
with the entity YAML. For repeated calculations, `load_config` validates
the YAML once and prepares the monthly calendar. Each call starts with
the same opening balances. You can change the sales or cost figures
without changing the model.

```rust
let config = std::fs::read_to_string("rust/model.yaml")?;
let model = au_fpa_pack::load_config(&config)?;
let mut sales = model.revenue()?;
let july = sales.get_mut("2026-07").unwrap();
july.insert("Sales".into(), 900.into());
july.insert("total".into(), 900.into());
let costs = model.cogs(&sales)?;
let expenses = model.opex(&sales)?;
let capital = model.working_capital(&sales, &costs)?;
let original = model.cashflow()?;
```

The supplied months set the period for all 3 calls. Cost of goods sold
uses the named sales channels. Variable expenses use `total`. Working
capital uses `total` from each table and checks that the month keys
match. Each row advances collections by one month. Include zero sales
and costs for idle months. Required amounts must be finite numbers.

Run `au-fpa-pack three-way rust/statements.yaml` to see profit and loss,
the balance sheet and the cash flow statement. Put the base configuration
under `entity`. Both `gst` and `payroll` are optional. In the example, July
closes with 1,114 in cash and 20 still owed for super.

```rust
let input = std::fs::read_to_string("rust/statements.yaml")?;
let statements = au_fpa_pack::three_way_from_config(&input)?;
let july = &statements.balance_sheet["2026-07"];
assert_eq!(july["cash"].as_f64(), Some(1114.0));
```

The balance sheet starts with the prior month. Opening equity is net
assets. Later equity follows profit. Inspect `check_balance` for the
remaining difference. Rust rejects material differences on its balance
and movement checks. As with the cash model, these checks allow $0.000001
for rounding. They cannot recover precision already lost in the inputs.

### Monthly payroll

Run `au-fpa-pack payroll-forecast rust/payroll-forecast.yaml` to estimate
monthly wages, bonuses, super guarantee, payroll tax, workers compensation
and leave provisions. List the requested `months` as YYYY-MM. A role's
`start_month` and `end_month` are inclusive. Set `sg_eligible` explicitly
for contractors. `total_cash` excludes leave accrual and `total_cost`
includes it.

The command uses the packaged super and payroll tax tables on the first
day of each month and enforces their review dates. Supply `sg_table` or
`payroll_tax_table` with `entries` and an optional `reviewed_until` to use
reviewed assumptions of your own. The forecast rejects taxable wages in 2 or
more jurisdictions if any month's annualised total passes the lowest threshold
among them. It models the Victoria, Queensland, WA and NT deduction tapers,
SA rate ramp, Queensland higher rate above $6.5 million, Tasmania 2-rate
structure and Victoria and Queensland surcharges and levies above $10 million
and $100 million, matching the Python forecast. Both reject ACT wages above
$20 million ($50 million before July 2026) and NT wages from $100 million
(from July 2026). Set
`assumptions.payroll_tax_registered` to `false` only for an employer
that is not liable in any jurisdiction in any month, because it removes payroll
tax from the whole forecast.

Use the returned rows as `payroll` in `settlement-events` alongside the
paydays, withholding inputs and due dates. Library callers can pass a
`PayrollForecast` to `payroll_forecast` and use each row's `payroll`
field for settlement.

### Payroll payments

Use `au-fpa-pack role-withholding PAYS.json --calculator FILE --engine-version VERSION`
to prepare regular pays for `settlement-events`. Pass the absolute path of
a verified Australian Tax Calculators executable. The default limit is
10 seconds per payment. Set `--timeout SECONDS` to change it. A refusal
stops the batch. Keep the complete report for its sources and warnings.
The [worked example](https://github.com/ryanduguid/OzFPA/blob/main/docs/recipes/schedule-withholding.md)
shows the input, the `role_withholding` rows and the resulting cash dates.

Supply dated events. Each needs a component, a source month, the obligation,
due and cash dates and a non-negative amount. Use `net_wages`,
`payg_withholding`, `super_guarantee`, `payroll_tax` or `workers_comp`.
The obligation date sets the expense month. The cash date sets the payment
month. A payment can come before its due date. Both dates must be on or
after the obligation. An earlier obligation still unpaid when the forecast
starts opens a liability.

Run `au-fpa-pack settlement-events rust/payroll-events.yaml` to turn monthly
payroll costs and paydays into events. Supply either
`payg_withholding_rate_assumption` or `role_withholding`. The rate method
splits monthly wages and withholding over the month's paydays. Supply role
earnings and previously calculated withholding as quoted AUD amounts with
up to 2 decimal places. Quoted amounts accept underscores and Unicode 18
decimal digits. Role totals must agree with the month's gross wages
within half a cent per payment. Keep the withholding calculation evidence
with the role records.

Wages fall due on payday. Super follows the paydays, and payroll tax and
workers comp accrue at month end. Give each payable component an explicit
`due_dates` row for its obligation date or configure a `due_rules` policy.
An explicit date takes precedence over a policy for the same date and component.

Run `au-fpa-pack settlement-events rust/payroll-due-rules.yaml` to combine
policies with a supplied workers comp date. Set the PAYG withholder category,
deferred BAS status and any eligible lodgment channel. Use payroll tax costs
for one jurisdiction per settlement run. For super, supply the reviewed date
range and the whole-of-state or territory holidays for that calendar. Use
`holidays: []` for a reviewed span with zero applicable holidays.
Use explicit dates for other arrangements, including large withholders and
workers comp. The example uses fabricated costs and an illustrative calendar.

Use `pay_days_before_due` to bring forward a component's cash date. Library
callers can pass functions to `settlement_events` and can use
`PaygDueRule`, `payroll_tax_due_date` and `super_guarantee_due_date`.
Use the returned events as `payroll` in the monthly, weekly and tax reports.

For just the monthly payroll table, run
`au-fpa-pack monthly-settlement rust/settlement.yaml` or call
`monthly_settlement` with `start_month`, `horizon_months` and `payroll`.

Run `au-fpa-pack weekly-settlement rust/weekly-settlement.yaml` or call
`settlement_weekly_flows` with `window_start`, `weeks` and `payroll`.
The result is a list for `disbursements` in the weekly cash forecast.
Each cash date goes in its own week. Payments outside the window are
omitted. When `weeks` is omitted, the window spans 13 weeks.

### GST and BAS dates

Use `gst: {}` for the bundled rate, fully taxable sales, fully creditable
purchases and original quarterly dates. Set `taxable_sales_pct` and
`creditable_purchases_pct` as fractions. Set `gst_rate` for a scenario.
Opening debtors and creditors exclude GST. Opening GST payable joins the
period containing the month before the forecast. GST needs a model without
bad debts. Stock purchases, operating expenses and capex enter input GST.

Run `au-fpa-pack monthly-gst rust/monthly-gst.yaml` or call `monthly_gst`
with `gst` and 2 maps of GST-exclusive amounts named `revenue` and
`purchases`. The maps must cover the same consecutive months. The result
gives `output_gst`, `input_gst` and `net_gst` by month without rounding.

Run `au-fpa-pack bas-schedule rust/bas.yaml` or call `bas_schedule` with
`gst` and consecutive monthly `net_gst` amounts. Positive amounts are
payments and negative amounts are refunds. An unfinished quarter stays
open. Dates roll forwards over weekends and the bundled public holidays.
The caller decides eligibility. For quarterly lodgment choose `original`,
`online` or `agent` under `lodgment_channel`. For `bas_cycle: monthly`,
use `original` unless applying the December agent date. In that case use
`agent` with `december_agent_date: true`.

The package reads the calendar bundled at build time. The current files
cover BAS period ends through June 2027 and holiday adjustments from
January 2026 through August 2027. A missing agent date or a required date
outside the reviewed range stops the calculation.

Run `au-fpa-pack gst-weekly-flows rust/gst-weekly.yaml` or call
`gst_weekly_flows` with `window_start`, `weeks` and the BAS schedule under
`schedule`. Put the result's `receipts` and `disbursements` into a
`cash13` input with the same window. Provide `expected_receipt_on` by
period label to move a refund to the date you expect the cash. With no
override the forecast uses the statement's effective due date. Payments
always use their effective due date. The default window is 13 weeks.

## Schedule tax payments

Use `au-fpa-pack payg-instalment-schedule rust/payg-instalments.yaml` for
quarterly PAYG instalments. Supply GST-exclusive `instalment_income` by
month, starting at a quarter boundary, and state whether
`deferred_bas_payer` applies. Give a `rate` or `notified_amounts` by
quarter-end month, each with an `amount` and `notified_on` date. The
`channel` and `december_agent_date` options use the same dates as the
activity statement the instalment sits on. A late notice uses its own
date rule. An incomplete last quarter is omitted.

Use `au-fpa-pack fbt-schedule rust/fbt.yaml` for the annual fringe benefits
tax settlement. Supply `fbt_year`, the signed `amount` and the applicable
`channel`. `fbt-weekly-flows rust/fbt-weekly.yaml` places payments in the
weekly cash forecast. Specify `expected_receipt_on` to include refunds.

Use `au-fpa-pack company-tax-schedule rust/company-tax.yaml` or
`au-fpa-pack individual-trust-tax-schedule rust/individual-trust-tax.yaml`
with the `income_year` ending 30 June, the caller's `amount` and applicable
`category`. Supply `lodged_on` for an individual or trust and
`notice_given_on` where it determines the payment date. Both programs use
the recorded categories and years in the bundled tables. Use
`income-tax-payment rust/income-tax-payment.yaml` with a known
`nominal_due_date`. Dates are rolled using the same holiday calendar as
BAS.

Put the income tax and instalment rows in `schedule` and run
`au-fpa-pack payments-by-month rust/tax-payments.yaml`. The output fits
`income_tax.payments` in a monthly forecast. For a refund, put the expected
date and signed amount in the input. Both the Rust and Python grouping
preserve small amounts when larger payments and credits offset each other.
If an intermediate sum overflows, both retry with exact rescaling. They
refuse a total that exceeds the numeric range or a rescaling that loses
input precision.

Use `au-fpa-pack tax-report rust/tax-report.yaml` to list supplied BAS,
PAYG instalment, FBT and company tax schedules, together with dated payroll
events. It groups PAYG withholding, super and payroll tax by component and
due date. Each schedule's nominal date, when supplied, is kept. The result
is sorted by due date, obligation and period.

### Monthly cash after tax and super

Run `au-fpa-pack tax-cashflow-overlay rust/tax-cashflow.yaml` or call
`build_tax_cashflow_overlay`. Supply consecutive months of operating cash
before these payments. The opening balance defaults to zero. Choose the
applicable categories, lodgment arrangements and amounts for the entity.

The example combines BAS, PAYG withholding and instalments, super, state
payroll tax, company tax and FBT returns and instalments. The company
payment moves from 28 February to 2 March. The first super payment leaves
cash in February although receipt falls due in March. The July FBT
instalment appears in `unmapped_obligations` and stays out of June cash.
Each obligation carries the rule source and the table's review date.
For payroll tax, the nominal date already includes the state's weekend
rule. The effective date also accounts for applicable public holidays.

Quote fractional opening balances, operating cash and individual payments,
such as `'200.10'`. Quote large integers too. Bare integers must fit the
YAML reader's signed or unsigned 64-bit range. The BAS net GST and PAYG
instalment inputs use the existing numeric schedules. Each resulting
obligation rounds to cents, with ties away from zero. Refunds increase cash.
Results use decimal strings. Rust callers can read signed integer cents
with `TaxCash::cents`. The command rejects amounts or running totals over
28 digits including cents.

Run `au-fpa-pack payday-super-deadline rust/payday-super.yaml` or call
`payday_super_deadline` to check one payday. Set `kind: initial_contribution`
only when applicable. A return keeps the receipt deadline. A resubmission
moves forecast cash to its own date. A rejection without resubmission keeps
the planned cash date and flags a risk with no expected receipt date.
Where the law does not settle whether a day is a business day, `due_date` is
the earliest possible date and `later_possible_due_dates` lists the others.
`cash13-from-export` leaves out super whose cash date falls before opening. If
a later date is possible, it lists the amount in the configuration's `notes`,
and its last note names the recurring costs it did not derive. The workbook and
the command output repeat the notes.
Both commands use the bundled holidays for super unless you supply
`calendar` with `reviewed_from`, `reviewed_until` and a list of `holidays`.
That override affects only super. Check the dates and assumptions against
the entity's notices before relying on a forecast.

### Proposed payment plans

Run `au-fpa-pack payment-plan-estimate rust/payment-plan.yaml` for a
fabricated instalment scenario. Supply the effective due date, the upfront
payment and date, the instalment amount and the first instalment date.
Use `frequency` to choose weekly, fortnightly or monthly payments. Monthly
payments keep the first instalment's day when the calendar allows it.
Use a quoted decimal such as `amount_owed: '12345.67'` to preserve exact
cents in YAML, including large amounts.

Each row shows the payment and the general interest charge and balance at
the end of that day. The payment that clears the balance accrues no interest
on its day. The bundled rates cover accrual only through their reviewed date.

Pass the returned `schedule`, a `window_start` date and optional `weeks` to
`au-fpa-pack payment-plan-weekly-flows`. The command defaults to 13 weeks.
Use the resulting disbursements in place of the original tax flow in the
scenario. Keep the statutory date in the base forecast.

## Split revenue by price, volume and mix

Run `au-fpa-pack price-volume-mix rust/price-volume-mix.yaml` for the sample
bridge. Give each line a unique name and use comparable units across lines.
Quote fractional amounts as plain decimals such as `'0.125'`. Quote integers
larger than the input format's integer range. Use `0` for zero.
Prior units must sum above zero. For a new line, enter zero prior units
and its stated prior price.

Each of the four revenue stages rounds from the exact amount to cents. The
effects reconcile to current less prior revenue for every line and in total.
The Rust result exposes signed integer cents. JSON amounts are strings with
two decimal places. The bridge ports Ryan Duguid's Apache-2.0 Python
`price_volume_mix` implementation.

## Schedule accounting depreciation

The crate reads locally saved `calculation-evidence/1` and
`lodgeit-calculation-evidence/1` records. It verifies the recorded SHA-256
digest of the calculation block and reports the producer's verdict, advisory
notes and movement gaps. Use evidence from a trusted source.

```text
au-fpa-pack depreciation-evidence pyfpa/au/fixtures/depreciation-evidence-lumbridge.json
au-fpa-pack depreciation-schedule pyfpa/au/fixtures/depreciation-evidence-lumbridge.json rust/depreciation.yaml
au-fpa-pack asset-movement rust/asset-movement.yaml
```

The packaged Lumbridge example uses fabricated figures. Supply months as
`YYYY-MM` and optional purchases as pairs of `month` and `amount`.
The schedule uses the supplied row order, assigning any extra cents to the
first rows. Purchases outside the forecast months are refused. Each output row
reports purchases as cash outflow and depreciation as a profit expense.
Each monthly charge must preserve its cents in both JSON and a display
rounded to two decimal places. Provider movements require exact arithmetic
throughout the reconciliation.

Enter `opening`, `additions`, `depreciation` and `closing` as quoted,
finite decimal strings for an asset movement. The optional `tolerance` defaults to
`0.01`. Native arithmetic uses a 28-digit context with ties to even.

## Review a saved forecast

Run `au-fpa-pack forecast-review rust/forecast-review.json`. The JSON file
carries the configured first month, forecast length and opening cash. Supply
the saved table in column and row order and give each row its index value.
Set `forecast.monthly_index` to true for monthly periods.

Set `income_tax` when the forecast uses an income-year provision and
`bad_debts` when it expenses bad debts. These flags require the corresponding
columns. Findings identify the failed or unavailable control and the affected
period. A clean forecast returns an empty list. Inputs and check results
must fit in finite binary64. JSON integers retain exact arithmetic until a
float participates or a result is compared. This includes integer opening
cash, monthly changes and actual closing cash in the roll-forward.

## Tie figures to their sources

Run `au-fpa-pack figure-ties rust/figure-ties.json`. Supply the report text
and one tie for each statement with figures. Give each tie a regular
expression and a source value for each capture group in order. String
sources match literally. Dollar amounts compare in half-up cents after
decimal context rounding. Other numbers compare as exact decimals.

Patterns use multiline Rust regular expressions with Python-compatible
word and whitespace classes. The Unicode tables follow the regex crate's
Unicode version. The command rejects lookaround,
backreferences, empty full matches and word boundaries where word
classification differs. The JSON list contains ties with missing, repeated
or mismatched statements and figures outside every single capture. Exit
status 0 means the list is empty. Status 1 reports findings and 2 reports
an invalid request.

## Review model assumptions

```text
au-fpa-pack model-assumptions rust/model.yaml
au-fpa-pack model-assumptions current.yaml --previous previous.yaml
```

The report gives the effective value and origin of each input, with
original seasonality weights and source file hashes. A comparison aligns
named lines by their validated names and reports changes to scope,
methods, values and origins.

Use the native model's YAML scalar types. YAML merge keys inherit supplied
values. An explicit field wins over an inherited one, and an earlier
mapping wins over a later one. Literal `<<` keys are rejected. The report
validates assumptions without calculating the forecast.

## Export an editable forecast workbook

```text
au-fpa-pack model-export rust/model.yaml forecast.xlsx
```

The Assumptions tab holds named blue inputs and the configuration file's
local modification date. Model calculates each month from those inputs.
Checks names the first failed control and shows the same status on all 3
tabs. Open the workbook in an application that recalculates Excel formulas.

The command runs the cash forecast before saving. It supports 1 to 120
months with days-based receivables and inventory and the monthly tax
approximation. It uses the native YAML scalar types and merge rules described
above. An existing destination is refused unless you add `--overwrite`,
and then a verified file replaces it atomically. The output
cannot link to the configuration. The receipt records both paths as UTF-8.
Expand home-directory shortcuts in your shell. Excel limits the debt checks
to 255 instruments and each formula to 8,192 characters.

Call `model_export` for a configuration file or `model_to_excel` for YAML
already in memory and an optional input date.

## Check a saved model

```sh
au-fpa-pack verify-structure forecast.xlsx
```

Use `verify_structure` from Rust or run the command above after editing a
monthly workbook. Read `passed`, `failures` and `checks_run` in the JSON
report. A completed report exits successfully even when `passed` is false.
An unreadable workbook or invalid range returns an error.

The check looks for missing or repeated months, calculation cells replaced
with values and formulas outside the allowed set of `SUM`, `MIN`, `MAX`
and `IF`. Each `check_` row needs a reference outside the check rows.
Quoted text never counts as a reference. Named inputs must cover the
numeric drivers on Assumptions, use blue text and contain values. The
check also visits hidden sheets for what-if data tables and local names
that can override a driver.

The command reads the saved cells without changing or recalculating them.
It checks layout only. To check the amounts against a forecast, use the
Python `verify_workbook` function. If a sparse worksheet or named range
would produce more than 10,000 findings, the report flags skipped gaps.

## Find numbers entered in a model

```sh
au-fpa-pack hardcode-report forecast.xlsx
au-fpa-pack hardcode-report forecast.xlsx --sheet Model --allowed 0,1
```

The command reads the saved worksheet once. It checks labelled rows in
column A from row 2, under consecutive month headings starting at B1.
It reports each typed number, including a zero typed over a formula. Within
formulas it allows the model constants 0, 1, 12, 30 and 4e-15 with either
sign. Use `--allowed` to replace that list. Custom constants also match
either sign. The check skips references,
quoted text and integer powers. It leaves the workbook unchanged.

Read `passed` in the JSON result. Each finding gives the cell, line label,
value and whether it came from a formula. A completed check exits successfully
even when it finds numbers. The library exposes `hardcode_report` and
`formula_literals`. Neither recalculates the workbook.

## Record and check generated outputs

```sh
au-fpa-pack manifest-write OUTPUTS --unhashed forecast.xlsx
au-fpa-pack manifest-verify OUTPUTS
```

`manifest-write` streams the files in an output folder, reuses an identical
`manifest.json` and publishes changed bytes atomically.
Repeat `--unhashed` for each excluded file, using
slash-separated names relative to the output folder. CSV, JSON, Markdown,
text and YAML files hash CRLF as LF. Other files hash their original bytes.
Finish writing the output folder before capturing its manifest. The command
refuses links and any active native staging directory it encounters.

`manifest-verify` reads the same format as the Python manifest command. It
returns a JSON list of missing, changed and extra files, grouped in that order.
An empty list exits 0. Reported mismatches exit 1. Unsafe or unreadable inputs
exit 2.

## Summarise flows for a June year end

Save monthly flows as `months.yaml`. Each row needs the same line names.

```yaml
2026-06: {sales: 90, costs: -50}
2026-07: {sales: 100, costs: -55}
2026-08: {sales: 120, costs: -60}
```

Run `au-fpa-pack fy-summary months.yaml --by quarter`. Both groups are
partial. June contributes 90 to Q4 FY2026. July and August contribute 220
to Q1 FY2027. A label alone says nothing about how many months are present.
Add `--require-complete` to reject an empty table, gaps or partial periods.
In Python use `fy_summary(frame, by="quarter", require_complete=True)`.
Use `--by half` for halves or omit `--by` for financial years. Results follow
calendar order. An explicit null contributes zero. Select flows
before summing. Closing balances, margins and rates need different treatment.

In Rust, pass a `MonthlyTable` to `fy_summary`. The label and date helpers
take a calendar date. `fy_month_range(2027)` returns July 2026 to June 2027.
Whole number columns keep integer precision. Totals must fit a signed or
unsigned 64-bit integer. A decimal or null anywhere in a column selects
floating point. The reader refuses a whole number that would lose precision
in that conversion. Floating sums retain small postings across cancelling
balances. Decimal inputs still have binary floating point precision.

## Reconcile model and actual amounts

```text
au-fpa-pack reconcile rust/reconciliation.yaml
au-fpa-pack variance-summary rust/reconciliation.yaml
au-fpa-pack pl-csv actual.csv
au-fpa-pack variance-summary --csv plan.csv actual.csv --tolerance 0.01
```

Use `pl-csv` or `read_pl_csv` for a flat UTF-8 export with `Account` and
`Amount` headers. Each account must be unique after trimming. Quote amounts
with commas. Parentheses indicate a negative amount. A blank field or a dash
means zero. Missing fields, malformed quoted records, repeated accounts and
non-finite amounts stop the import. Both Python and Rust reject an unfinished
quoted field or extra characters after its closing quote. This also applies
to mapped ledger files. Use `xero-report` for report headings or tracking columns.

Give `model` and `actual` the same line names. Rows follow the order of
`actual`. A percentage divides the variance by the absolute actual, so it
keeps the sign of the variance on loss lines. Two zero amounts produce a
zero percentage. A non-zero model against a zero actual produces JSON
`null`. The default tolerance is 0.01. The summary expects numeric amounts
and a finite, non-negative tolerance. It returns the lines outside tolerance,
the first line with the largest absolute variance and the net variance.

For mapped ledgers, `reconcile-source` adds the postings for each target
before rounding the result to floating point. This matches the monthly
import. The mapped total sums the unrounded target amounts. The source
total sums all original amounts, including ignored and unmapped rows.
The default tolerances are unchanged. A small posting that used to disappear
between large amounts can now change whether the control passes.

## Report segment and product profitability

```text
au-fpa-pack segment-pnl rust/segments.yaml
au-fpa-pack segment-rollup rust/segments.yaml
au-fpa-pack segment-channels rust/segments.yaml
au-fpa-pack sku-profitability rust/sku.yaml
```

Give each segment a `name`, `net_sales` and `ebitda_margin`. Optional
`growth_rate` defaults to zero. The roll-up retains small amounts when large
gains and losses cancel. It computes the consolidated margin from total
adjusted EBITDA divided by total net sales. For forecast channels, supply a
blended `cogs_pct` and a `growth_rate` greater than −1. The channels carry
12 equal seasonal weights.

Give each SKU a `name`, `units`, `price` and `unit_cost`. The result
gives revenue, cost of goods sold, gross profit, gross margin, revenue share
and cumulative revenue share. Rows with equal revenue keep their input
order. The Pareto breakpoint counts rows through the first one that reaches
`threshold`, which defaults to 0.8. If the threshold is unreachable, the
count is the number of rows.

## Model a unit sale and calculate leverage

```text
au-fpa-pack divest rust/divestiture.json
au-fpa-pack net-debt-to-ebitda rust/leverage.json
```

Both commands use the saved forecast review's ordered JSON table. For a
sale, `sale_month` counts the full months that retain the unit. Supply its
monthly `carve_out`, the sale proceeds, the annual interest rate and the
tax rate applied to positive monthly pretax income. The report recomputes
profit and cash flows after the sale. Forecasts carrying `tax_paid` require
a separate income-year tax calculation and are refused. The opening balance
comes from the exact difference between the first close and first movement.
Each closing balance rounds once after accumulating the full cash movements.

For leverage, supply EBITDA by month and `debt_balance`. Optional `cash`
defaults to zero. The output is net debt divided by annualised EBITDA.
An empty forecast or exact-zero EBITDA returns JSON `null`.

## Score forecast totals

When you already have one value per line, run
`au-fpa-pack score-forecast totals.yaml`. For example, save these figures
in `totals.yaml`.

```yaml
predicted: {revenue: 90, ebitda: -3}
actual: {revenue: 100, ebitda: -4}
weights: {revenue: 3, ebitda: 1, ending_cash: 0}
```

Revenue came in above the forecast. Its signed error is −0.1. The forecast
loss was smaller than the actual loss, giving an EBITDA error of +0.25.
The normalised weights are 0.75 and 0.25, so fitness is 0.1375. The output
includes the sign of each actual. Zero weight disables ending cash.

In Rust, pass the same text to `score_forecast_from_config` or use
`score_forecast` with ordered maps of values. The default weights are the
same as for monthly scores. Each positive weight needs a finite forecast
and a finite, nonzero actual in matching units. A negative weight, a
positive weight that rounds to zero or a non-finite result stops the score.

To calculate your own totals from a `MonthlyTable`, call `extract_lines`
for the forecast and `aggregate_periods` for the actuals. Each function
uses the supplied months in calendar order. A gap adds no observations.
Use `monthly_actuals_score` to check that both series cover the same
consecutive months.

## Score monthly forecasts

Run `au-fpa-pack monthly-actuals-score rust/monthly.yaml` from the checkout
or pass the YAML text to `monthly_actuals_score`. Supply `forecast_by_month`
and `actuals_by_month` for the same consecutive months. Use `YYYY-MM` keys.
Order does not matter. For example, to score revenue alone, save this input
and pass its path to the command.

```yaml
score_lines: [revenue]
forecast_by_month:
  2026-06: {revenue: 90}
actuals_by_month:
  2026-06: {revenue: 100}
```

Here the signed error is −0.1 and the fitness is 0.1. Lower fitness is
better. The default lines and weights are ending cash (0.4), EBITDA (0.3),
revenue (0.2) and gross margin (0.1). In YAML use `ending_cash`, `ebitda`,
`revenue` and `gross_margin`. Other selected lines default to weight 1.
An explicit `weights` mapping replaces the defaults. Only positive weights
require evidence.

Supply the final closing cash balance and every month's flows. For gross
margin supply `gross_profit` and `revenue` each month. The score divides
their totals. Zero total revenue gives zero margin. A zero actual for any
active line makes relative error undefined and the command refuses the score.

For a backtest, call `holdout_backtest` with the actuals, the number of final
months to reserve and a fitting function. The function receives the earlier
months in order. It supplies forecast rows for exactly the reserved months.
Keep any other information from those months out of the function. Earlier
history may have gaps. The reserved months must be consecutive. The library
example shows a forecast that carries forward the last observed revenue.

## Roll a forecast forward

Run `au-fpa-pack reforecast roll.yaml` with the packaged `rust/roll.yaml`
example or call `reforecast_from_actuals`.
Build the input from the previous run and the updated ledger.

| Field | What to supply |
| --- | --- |
| `forecast` | The previous weekly configuration, including its predicted flows |
| `predicted` | The complete previous `receivables` list, including unplaced invoices |
| `actuals_by_week` | Consecutive closed weeks from the start, keyed by ISO start date. Give receipts, disbursements and ending_cash for each. |
| `invoices`, `receipts`, `open_invoices` | The updated paid history, payments and outstanding balances |

For example, a week starting 2 March with opening cash of 50, receipts of
200 and payments of 100 has the following entry.

```yaml
actuals_by_week:
  2026-03-02: {receipts: 200, disbursements: 100, ending_cash: 150}
```

The next window starts on 9 March with 150. The fortnightly rent is next
due in week 2. Invoice B stays open because the example has just one paid
invoice. Use the returned `config`
directly for `cash13`. It already includes the new receipts. The
`changes` rows identify paid, new, changed and unchanged invoices. A change
means the amount or expected date moved. Keep a consistent spelling for
each invoice ID. The number 17 and the text '17' identify the same invoice
across forecasts. Quote leading zeroes when they matter.

## Find actions for a week with a shortfall

Run `au-fpa-pack risk-week-actions actions.yaml` or pass the same text to
`risk_week_actions`. This example closes 50 short in weeks 1 and 2.

```yaml
forecast:
  window_start: 2026-03-02
  opening_cash: 50
  weeks: 3
  receipts:
    - {name: Sale, amount: 200, start_week: 3}
  disbursements:
    - {name: Supply, amount: 100, start_week: 1}
receivables:
  - {invoice: A, customer: East, amount: 200, due_on: 2026-02-27, week: 3}
payables:
  - {bill: B, payee: West, amount: 100, due_on: 2026-03-09, week: 1}
```

Collecting A earlier could help either week. Paying B on its due date
could help week 1 only. The command lists up to 3 actions for each week
below zero, or below the headroom buffer when there is a facility.
It ranks the largest amount first and breaks ties by source. Count a
repeated action only once across the forecast.

Supply both lists, using `[]` when empty. Each invoice or bill needs a
unique text or integer identifier. Quote identifiers with leading zeroes.
Use the forecast payment week for a bill. For an invoice outside the window,
omit its week or set it to null. Each placed row must match a separate
forecast posting to the cent in its week. Check the party yourself because
the forecast matches amounts. Use the applicable due date for each bill,
including tax. The command makes no payments and leaves the forecast intact.
You can use the predicted `receivables` directly when the original open
invoices included `due_on`.

## Simulate late payments

Run `au-fpa-pack cash-floor-bands delays.yaml` with the following example.
The library function `cash_floor_bands` takes the same YAML as a string.

```yaml
opening_cash: 100
window_start: 2026-10-01
window_end: 2026-10-10
seed: 7
runs: 200
events:
  - {id: invoice, date: 2026-10-01, receipts: 100, payments: 0}
  - {id: bill, date: 2026-10-04, receipts: 0, payments: 150}
delays:
  - {ids: [invoice], low_days: 0, high_days: 9, basis: Example payment window}
```

In 107 of these 200 runs the invoice arrives after the bill falls due.
Cash then drops to −50. Each of the P10, P50 and P90 columns follows the
first run that reached that ranked minimum. Each row shows that run’s
lowest closing balance for the week. The final week can be shorter.

Each delayed event draws independently from its inclusive range of 0 to
366 days. Keep event order and the seed fixed to reproduce the draws.
Payments beyond the end date fall outside the calculation. The ranges are
assumptions. The counts describe these runs only.

Use unique, non-empty text IDs, a seed from 0 to 2^63 − 1 and 1 to 100,000 runs
(default 1,000). Set `buffer` to count runs that drop strictly below a
chosen balance. It defaults to zero. Each amount must be finite and
smaller than 2^53 in magnitude. Only opening cash may be negative.
The simulation rounds each amount separately to cents, with half cents
rounded away from zero.

## Compare collections

Run `au-fpa-pack collections collections.yaml` or pass the same text to the
library function `collections`. Start with the following schedule.

```yaml
opening_cash: 50
window_start: 2026-10-01
window_end: 2026-10-14
events:
  - {id: invoice-a, date: 2026-10-10, receipts: 100, payments: 0}
  - {id: invoice-b, date: 2026-10-05, receipts: 50, payments: 0}
  - {id: rent, date: 2026-10-03, receipts: 0, payments: 120}
receivables:
  - {id: invoice-a, debtor: A, due_date: 2026-10-01}
  - {id: invoice-b, debtor: B, due_date: 2026-10-05}
days_sooner: [7, 14]
```

The lowest closing balance is −70 after rent. Moving A’s receipt forward
7 days puts it on the rent date and raises the low to 30. Moving B’s
receipt has no effect because its expected date is already its due date.

The `debtors` rows rank debtors by the sum of each invoice amount times
its days late. Debtor names break ties.
The `levers` rows test one debtor at a time. For each entry in `days_sooner`,
the largest gain comes first. Give distinct whole numbers from 1 to 366.

Each receivable names a receipt by its unique, non-empty ID and supplies
its due date. The revised date is the latest of the shifted date, the due
date and the first day. This can move an early receipt later and reduce cash. Receipts outside the window
count towards the ranking but affect cash only on dates inside it. These
calculations do not predict when debtors will pay.

## Read economic driver series

The library reads RBA and ABS driver series from CSV text that you have
already downloaded. It does not fetch them. Call `rba_series` with a name
from `RBA_SERIES`, such as `cash_rate_target`, the text of its RBA table and
the retrieval date. The latest day in each month supplies that month's
value. Call `abs_series` with a name from `ABS_DATAFLOWS` and the SDMX-CSV
text, selecting a single series with column and value pairs in `dimensions`.
Both functions record blank, out-of-range and unreadable observations, such
as `n/a`, as skipped. They refuse other date or period spellings,
conflicting values and ambiguous selections.

`save_snapshot` writes the series as JSON with the bytes of the Python
package, apart from Python's CRLF line endings on Windows, and never replaces
an existing file. `load_snapshot` reads a snapshot from either implementation.

The `driver-snapshot` command reads one saved table and saves its snapshot.
Give the source, `rba` or `abs`, the series name, the file, the date you
downloaded it as `YYYY-MM-DD` and the output folder. For an ABS series, add
a `COLUMN=VALUE` pair for each dimension that selects it, using the columns
and codes in the file. An RBA series takes no pairs. The command prints the
path it wrote. It creates nothing when it refuses the source, the name, the
date, a pair or the contents of the file.

```text
au-fpa-pack driver-snapshot rba cash_rate_target f1-data.csv 2026-08-28 data/drivers
au-fpa-pack driver-snapshot abs wpi wpi.csv 2026-08-28 data/drivers REGION=AUS
```
