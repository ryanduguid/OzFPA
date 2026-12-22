# Rust coverage

The `au-fpa-pack` crate projects weekly cash, estimates receipt dates, rolls
forecasts forward and ranks actions for shortfalls. It runs without Python.
The existing `pyfpa` imports and `openfpa` commands remain
available to skills, workbook users and Python callers. The crate has its own
command name so the 2 installations can share a directory. Both implementations
are maintained until a decision on which one stays.

## Cash planning and ledger checks

The native `invoice-cash`, `supplier-cash`, `restricted-cash`, `grant-cash`,
`project-cash` and `quarter-close` commands read the existing example inputs.
Compare amounts, dates, identifiers, allocations, evidence and refusal cases
with the Python consumers used by the joined workflows. Preserve the original
bytes for digest checks. The optional quarter ZIP holds the same 4 workpapers
and forecast snapshots, 8 CSVs, 3 scored snapshots and one quarter summary.
Compare contained records, not ZIP metadata.

`revenue-bridge` extends the existing price, volume and mix calculation with
both ledger differences and their unexplained change. `cash13-decisions`
and `opening-buffer` use the weekly forecast model. Weekly cash keeps binary64
precision. The runway compares closing cash, headroom and the headroom
buffer to the cent, rounding half to even, but finds the lowest week from
the unrounded balances. Ledger values use decimal strings. Use ISO dates,
non-blank evidence, unique record keys and the bounded amounts in each
example.

Run `cargo run --locked --example utility_demo` from the checkout for the
invoice and revenue workpapers. The `ridgeline` Cargo example writes the
decision pack and the liquidity grid. These replace the standalone
`utility_demo.py`, `operating_variance.py`, `decisions.py` and
`liquidity_grid.py` examples. Run `cargo test --locked --example ridgeline`
as well as the main suite. The monthly demo still uses the Python workbook API.

## Existing comparisons

The revenue bridge and Xero import use the crate's Unicode decimal digit
table, including U+11DE0 to U+11DE9 from Unicode 17. Python 3.14 uses
Unicode 16.0.

`xero-report --gst-exclusive-control` calls `XeroReport::gst_inclusive`.
Compare its true, false and null results with `io/xero_au.py::detect_gst_inclusive`.
The command requires an explicit, finite positive control for this check.
Omitting it preserves the original report receipt. Passing a malformed or
non-positive amount is a command error.

The weekly workbook port compares each Forecast and Scenarios cell and the JSON
receipt with the signed Python source on the same YAML inputs. The ZIP encoders
write different package metadata. Scenario labels are literal text in both
builds after the Python writer fix. The published 0.9.0 wheel supplies the
Forecast-only workbook reference.

For monthly reports compare `to_briefing_md` and `render_scorecard` as
UTF-8 bytes, including the final newline. The native monthly table orders
months and columns by key. Supply that ordering to the Python comparison.
Test integer totals above 64 bits separately from Excel's numeric cells.
The writer uses Ryu so large values read back as floating point numbers
instead of rounded integers. Compare the raw worksheet XML and verify
that changed numeric spellings represent identical binary64 values.
For scenarios, compare literal labels with the checkout. Python 0.12.1
can write a formula or an error for those labels.

The accounting export port compares the command's JSON, YAML bytes and
resulting weekly cash against the Python checkout. The opening date checks
also use the published 0.11.0 wheel. Both builds preserve account selection, CSV
validation, default weeks, BAS timing and the no-overwrite rule. Rust emits
its own diagnostic text for an invalid horizon, a missing prior date or a
period outside the reviewed BAS calendar.

The CLI and workbook tool also accept payroll and loan schedules and paired
invoice and receipt histories. The importer checks the payment cutoff before
selecting the conditional median. It distinguishes wages, withholding due
dates and the date super leaves the bank. Tests cover the quarterly
transition, earlier paydays, split receipts and month-end repayments.

Weekly workbook cells follow the Python writer's 16 significant digits.
The forecast and JSON receipt retain binary64 precision. If rounding a
finite cell would overflow, the workbook retains the finite input.

The saved Xero file port exposes `xero-report`, `xero-budget` and
`xero-reimport`. The weekly cash import shares the report parser. Tracking
comparisons require the explicit flag for report-style P&L exports. The
budget takes a saved single-budget response and chart of accounts and refuses
duplicate response keys, ambiguous amount fields and inconsistent months.
Re-import reports compare supplied account codes and metadata and leave
their files and registries untouched. The new report reader refuses populated
fields beyond the header and postings without an account. Both readers skip
unlabelled rows populated only in unused comparison periods. Totals retain
small postings across large opposing balances. The weekly import uses the
same checks. Opening balances must come from the day before the forecast.
The first report column supplies that date. Flat files need an explicit
date. A conflicting title or supplied date stops the import before writing.

The native MCP server advertises 2 tools, `cash13_workbook` and
`variance_summary`, and the same protocol versions as the Python checkout.
Python also has `cash13_backtest`, which the native server lacks. For the
2 shared tools, schemas, reply data, derived YAML and workbook cells are
compared directly. The server identifies its Cargo version and
uses native diagnostics. File access stays relative to the opened workspace.

The workspace learning port covers `correction-record`, `correction-list`,
`experiment-list`, `scorecard-render` and `context-pack`. Compare the exit
status, JSON receipt, standard error and files created or changed with the
signed Python checkout and the published 0.9.0 wheel. Keep lexical record
order, correction and experiment schemas, scorecard formatting and context
ranking. Include invalid saved records, filtered and empty results, legacy
snapshots and repeated correction writes. Saved records retain the Python YAML rules for legacy
boolean spellings and distinguish YAML timestamps from quoted text. Failed
commands preserve existing records and scorecards.
Native file and schema diagnostics identify the affected record. The Rust
commands stay within the opened workspace and refuse linked file destinations.
The existing Python distribution continues to serve its own CLI and API.

`experiment-record` ports `memory/experiments.py::save_experiment` to
`CompanyWorkspace::record_experiment`. Both validate the record and require
explicit permission to overwrite it. Compare filenames and every field after
each reader loads the other writer's YAML. The native command returns the
path as JSON and uses the workspace's flow style for YAML. It locks the
workspace and refuses links and reserved device names. Existing Python
callers can still use `pyfpa.save_experiment` with a directory of their choice.

For `memory/retrieval.py`, compare the full ordered index, every hit and the
rendered Markdown against the 0.12.1 wheel. Read each language's saved index
with the other. File order follows the platform. Equal scores use the original
relative path on both platforms. The one-off command reads each document
without persisting it. The reusable library index holds the full text.

Exercise intake headers with quoted and plain flags, dates, legacy numbers
and YAML merges. After a successful update, reload the file in Python and
compare all prior facts and notes. Rust refuses duplicate keys before writing.
The Python reader keeps the last value.

The research port uses the same objective, epoch and model registry records
as the Python API. It compares clamped improvements, the raw regression
guard, scaled weights, hard checks and the complexity cost. A recorded
promotion recomputes eligibility against the current objective and checks
both model identities. Compare reloaded saved records and the list of files
changed. The native writer uses quoted JSON syntax supported by the YAML
reader. Native promotion publishes both records under the workspace lock.
Recorded promotions seal their epochs. When a metric difference overflows
before normalisation, both implementations divide the operands first to
recover a finite relative change. The regression limit still applies before
clamping. An unrepresentable ratio still fails.

Compare both the accepted values and the rejected records when testing
research files. Saved rows must have named fields, including nested checks.
In a numeric field, YAML `010` means 8 whilst the string `"010"` converts to
decimal 10. Quote labels such as `"1:20"` so Python reads them as text.
The native reader still accepts unquoted labels saved by earlier versions.

Snapshot capture runs the monthly model or reduces a forecast covering the
same configured months. Snapshot scoring uses the stored predictions with
aggregate actuals or monthly actuals covering those months. The saved record
preserves original assumptions, including the seasonality shares, and uses
PyYAML-compatible scalar spelling. The workspace lock serialises capture and
score updates and the file is published atomically.

Portfolio discovery reuses the saved snapshot and correction readers.
The miner selects the best snapshot and reads corrections once per workspace
before grouping the six assumptions. It computes the population deviation
from exact binary64 values and rounds the result before dividing by the mean,
matching the Python threshold decision. Discovery compares the manifest paths,
candidate order, medians, dispersions and exact generated skill bytes.
Compare recovery errors by line and syntax errors by filename and category.
Portfolio discovery and validation read the saved workspace evidence.
Prior validation reads the selected snapshot and corrections together and
sorts the usable driver values once. Each fold reforecasts with the median
of the remaining clients and uses the original score weights and recovered
actuals. Candidate digests, per-process HMAC-SHA256 validation attestation,
automated confidentiality screening, practitioner approvals, promotion, library
seeding and prior withdrawal are also mirrored natively in `au-fpa-pack`
(`rust/portfolio_approval.rs`, `rust/portfolio_library.rs` and the
`portfolio-library`, `portfolio-approval-record`, `portfolio-approval-load`,
`portfolio-seed` and `portfolio-withdraw` commands), alongside the Python
portfolio workbench.

The standalone `tools/driver-fetch` binary crate isolates HTTPS transport
(`ureq` with `rustls`) from the offline `au-fpa-pack` crate and snapshots RBA
and ABS driver series via `rba_series`, `abs_series` and `save_snapshot`.
Run `cargo test --locked --example lumbridge_eval` for the native Rust cash
trough evaluation mirroring `evals/lumbridge_cash_trough.py`. The mutation
score runner in `.github/mutation-score/` runs natively in Rust against the
repo's Python test environment.

The company workspace port covers `connector-scaffold`, `connector-list`,
`connector-validate`, `onboarding-render` and `doctor`. Both Python
references supply the schema 2 bundle, fixture totals, Markdown and ordered
diagnostic checks. The native scaffold returns an `au-fpa-pack` validation
command and retains the existing companion Python files. Fixture-mode
validation reads the saved CSV through the opened bundle and runs the
built-in reconciliation. Native connector readers share the workspace lock
with scaffolders. The native connector paths refuse linked files and
non-portable fixture paths. Onboarding stages both documents and restores
the profile if proposal publication fails. A missing model registry is the
empty registry, as in Python. Compare status, receipt and changed file bytes
on both hosts. Native diagnostics retain the same error type and check names.

When comparing table profiles, use the same file format on both sides.
A spreadsheet boolean and a cell containing the text `TRUE` can remain
distinct even when the CSV reader groups those spellings. Check the first
worksheet, including leading blank rows and Excel errors. Test large integer
identifiers with missing values as well as a column of identifiers alone.
Duplicate counts describe the parsed rows and exclude any implicit index.

| Python source | Rust result |
| --- | --- |
| `pyfpa/cash13/schemas.py` and `flows.py` | Checked inputs and the dates or weeks on which each flow falls |
| `forecast.py` | Base weekly receipts, disbursements, net cash, closing balance and any headroom |
| `borrowing_base.py` | Weekly eligible AR ageing, optional inventory advance, reserves, effective facility cap and overadvance detection |
| `discounts.py` | Exact implied APR, net saving vs borrowing rate, weekly liquidity-floor checks and ranked early-pay recommendations |
| `runway.py` and `scenarios.py` | Reusable adjusted inputs and ordered comparisons, including the base case and every breach week |
| `io/reporting.py::forecast_to_excel` for weekly cash | Forecast and requested Scenarios worksheets with the same typed cells, scenario order and blank breach weeks |
| `cash13/exports.py` and the Xero balance sheet reader | Weekly YAML from flat and report-style balance sheets and aged CSVs, including monthly or quarterly BAS, lodgment choices and separate opening PAYG withholding |
| `io/xero_au.py`, `io/xero_budget.py` and `memory/reimport.py` | Saved report postings and tracking totals, optional GST-exclusive revenue controls for reports and budgets and read-only account and metadata comparisons |
| `mcp_server.py` | The stdio protocol, discovery and both workspace tools, including staged publication of a derived config and workbook |
| `memory/inspection.py` | Bounded file inventory and filename signals. File links must resolve inside the selected directory. |
| `memory/lineage.py::profile_table` | Column names, row counts, missing values and duplicate rows from delimited text or the first Excel worksheet |
| `memory/workspace.py` and the workspace status command | Initialisation that fills missing seed files and status of intake, models, sources, mappings and generated connectors |
| `memory/intake.py` | Questions by topic, confirmed answers and conflicting evidence in the existing Markdown file, with Python and Rust sharing the workspace lock |
| `research/objective.py`, `research/epochs.py` and `research/registry.py` | Objective loading, weighted challenger evaluation, epoch history and model promotion with explicit approval |
| `portfolio/recover.py`, `portfolio/manifest.py`, `portfolio/mine.py` and `portfolio/validate.py` | Signed and legacy actual recovery, best-snapshot selection, prior mining, leave-one-out validation and matching generated skill discovery |
| `io/manifest.py` | Streaming output hashes, atomic manifest publication and ordered verification problems with the Python manifest format |
| `memory/entrypoints.py` | Named company commands, declared inputs and outputs, listing by kind and explicit replacement through the shared workspace lock |
| `memory/connectors.py` | Schema 2 manifests, staged bundle scaffolding, ordered listing and built-in CSV fixture reconciliation |
| `memory/onboarding.py` and `memory/diagnostics.py` | Cited business profiles, proposals for human approval and ordered workspace contract checks |
| `memory/lineage.py` source and mapping registries | Ordered updates, duplicate refusal and overwrite through a shared Python and Rust workspace lock |
| `memory/lineage.py` reconciliation and flat actuals | Exact account mappings, control variance with a half-cent default, monthly series and refusal of non-finite totals |
| `bands.py` | Seeded delays, counts below zero and the buffer, and the weekly paths of the first runs at each ranked minimum |
| `levers.py` | Debtor lateness and the effect of moving one debtor’s receipts at a time |
| `actions.py` | Up to 3 actions per risk week, matched to the flows already in the forecast |
| `receivables.py` | Paid history cut-off, conditional medians from issue or due dates, explicit fallback and one flow per invoice inside the window |
| `reforecast.py` and the closed week checks in `backtest/weekly.py` | Reconciled opening cash, rolled flows, updated placements and invoice changes |
| `au/depreciation.py` | Verified calculation evidence, asset movement, whole-cent straight-line schedules and separate cash and profit effects |
| `analysis/forecast_review.py` | Ordered controls for a saved forecast's months, inputs, profit and cash identities and closing cash |
| `analysis/figures.py` | Source checks for captured figures in generated prose, with a separate finding for each untied number |
| `analysis/assumptions.py` | Effective inputs, their supplied or default origins, comparison changes and exact input hashes |
| `excel/model_workbook.py` | Named seasonal and other inputs, live monthly formulas, cash and schedule checks and atomic XLSX export |
| `excel/verify.py` | Formula literals and a read-only check for numbers entered in labelled monthly rows. The native check reads saved cells in row order and ignores cached formula results. Formula evaluation stays in Python. |
| `excel/structure.py` | `verify-structure` reads named input ranges, styles, worksheet scopes, model formulas and what-if tables, including hidden worksheets. A string starting with `=` is still text. Formula checks ignore quoted text and inspect the interior of ranges. |
| `analysis/pvm.py` | Ordered price, volume and mix effects with exact stage-by-stage half-up cents and matching total revenue changes |
| `analysis/reconcile.py` and the variance summary in `mcp_server.py` | Reconciliation in actuals order, a nullable variance percentage and summary of breaches and the largest gap |
| `io/pl_csv.py` | Account amounts from flat profit and loss files and direct comparison of 2 files. Both languages refuse unfinished quoted fields and trailing text after a closing quote, including in mapped ledgers. |
| `au/calendar.py` | Australian financial year, half and quarter labels, month ranges, display dates and grouped totals for rectangular numeric monthly tables |
| `analysis/segments.py` | Ordered segment profit lines, accurately summed adjusted EBITDA and weighted margin, and forecast revenue channels |
| `analysis/sku.py` | Product profitability, stable revenue ranking and cumulative shares with a configurable Pareto breakpoint |
| `analysis/divestiture.py` | A transformed saved forecast, exact cash roll-forward and net debt over annualised EBITDA |
| `backtest/weekly.py` and the weekly fields in `backtest/score.py` | Signed errors, actual signs, normalised weights and fitness for each week and all closed weeks together |
| `backtest/score.py` | `extract_lines` and `aggregate_periods` reduce monthly tables. `score_forecast` scores any pair of line totals, including losses and custom metrics. |
| `backtest/holdout.py` | Fit on earlier months and score only the held-out months. Saved monthly comparisons require matching consecutive periods. |
| `backtest/snapshot.py` and snapshot scoring in `backtest/score.py` | Workspace forecast capture, matching the forecast months, saved predictions and signed actuals with atomic score updates |
| `backtest/learn.py` | Relative adjustment caps, repeated directional misses and scorecards from in-memory scores or saved forecasts |
| `io/reporting.py` | Markdown briefings with optional runway details and monthly or weekly XLSX exports with an optional scenario comparison |
| `config/schemas.py` and `models/cashflow.py` | Base monthly entity forecast and the effect of moving one receipt |
| `models/revenue.py`, `cogs.py`, `opex.py`, `debt.py` and `working_capital.py` | Five monthly tables from one entity, including channel sales, expenses, debt service and working capital |
| `models/three_way.py` | Profit and loss, balance sheet and cash flow with optional GST and payroll events |
| `au/payroll.py` | Monthly wages, effective-dated employer costs and leave provisions in the requested month order |
| `au/payg_withholding.py` and `io/native_tax.py` | `role-withholding` checks regular pays, calls the selected local calculator and returns settlement rows with the full evidence in payment order |
| `au/payroll_settlement.py` | Dated payroll events using average-rate or exact per-role withholding, monthly liabilities and weekly cash flows |
| `au/paygw.py`, `au/payroll_tax.py` and `au/super_guarantee.py` | Payroll settlement date policies using reviewed rule tables, a caller-supplied super holiday calendar and explicit date overrides |
| `au/gst.py` | Monthly GST, BAS payments and refunds with holiday adjustments, and weekly cash flows using caller-supplied refund dates |
| `au/payg_instalments.py` | Quarterly instalments by rate or notice and signed payments grouped by due month |
| `au/fbt.py` | Annual settlements and weekly cash flows using caller-supplied refund receipt dates |
| `au/company_tax.py` and `au/individual_trust_tax.py` | Recorded payment dates and the caller's tax amount, with the individual and trust notice and staggered-date rules |
| `au/tax_report.py` | Dated schedules with grouped payroll taxes and super |
| `au/payday_super.py` and `au/tax_cashflow.py` | Fund receipt deadlines and all 8 cash categories, with original dates, source references, breach flags and out-of-window obligations |
| `au/payment_plan.py` | Estimated ATO instalments, daily interest and weekly scenario disbursements |
| `au/drivers.py` without downloads | RBA and ABS driver series from saved CSV text, with skipped observations in source order, and snapshots with the Python JSON bytes |

The Rust `calculate_role_withholding` function reads a JSON array of
`RolePay` objects. It checks the whole input before calling the calculator.
Only earnings, period, scale, financial year and scope confirmation go to
the calculator on stdin. The caller chooses the executable and pins the
version outside the JSON. Rust keeps the Python text line endings in the
replies. It returns the settlement rows and evidence strings as parallel
arrays. Errors use the native command's diagnostics and exit code 2.
Rust requires quoted AUD amounts within the settlement range and a timeout
that fits a positive `Duration`. It requires an `.exe` on Windows and limits
each output stream to 1 MiB per pay. The streams use unnamed temporary
files that the operating system removes when their last handle closes.
The executable must be on a local drive. No tax tables are copied.

The native role tests exercise settlement, invalid replies, timeouts and
batch refusal. The checkout comparison below also runs both adapters with
the same local test executable across 30 June and 1 July.

The driver series port reads text that the caller has already downloaded.
The `driver-snapshot` command saves one series from one saved file, with the
download date given by the caller. For live batch downloads, `tools/driver-fetch`
provides the standalone Rust CLI (`ureq` with `rustls`) whilst
`scripts/au_drivers_snapshot.py` remains available for Python callers.
Rust refuses some inputs that Python reads or skips: RBA dates other than
`DD-Mon-YYYY` and `YYYY-MM-DD`, ABS periods other than `YYYY-MM`, `YYYY-Qn`
and `YYYYQn`, ABS `YYYY-MM` periods in years 1 to 12 with months 13 to 99,
most of which pandas reads as other dates, empty or repeated ABS column names and an
ABS data row longer than the header, where pandas would take an implicit
index. For snapshots it
also refuses a `source` or `name` that cannot form a file name, numeric
strings and booleans as values, and `retrieved` given as a timestamp or
date-time. It refuses JSON that repeats a known key or contains a lone
surrogate, `NaN` or `Infinity`, a number outside the binary64 range,
nesting deeper than serde_json allows or an object whose first key is
serde_json's private raw-value marker. Rust writes snapshots with LF line
endings everywhere, whereas Python on Windows writes CRLF. Both read either.

The cash flow command returns the same forecast columns as
`cashflow_from_config`, keyed by month. The schedules command calculates
all 5 tables from the same entity. For an individual schedule, call
`revenue_from_config`, `cogs_from_config`, `opex_from_config`,
`debt_from_config` or `working_capital_from_config`. The cost and
working capital functions also accept external monthly tables. Compare
the columns by name. Supply finite numbers and matching months for
sales and cost of sales. Use `forecast_to_excel` to export a table.
Rust refuses to generate periods beyond 9999-12. The Python package
can continue into year 10000. Supplied rows do not require generation
of the configured calendar.

For repeated calculations, `load_config` takes the entity YAML text
and returns an `EntityConfig` with a validated calendar. It accepts
the same YAML merges as the workbook. Use `schedules` for all 5 tables,
`cashflow` for the base cash flow or `revenue`, `debt`, `cogs`, `opex`
and `working_capital` separately. Supplied tables affect only the call
that receives them.

Use YAML numbers, booleans, whole month counts and dates in years 1 to
9999. Python can coerce some additional scalar spellings.

Growth compounds once per forecast year. Seasonality follows the calendar
month. The model retains sales history for collection lags
and updates loan balances, provisions and cumulative cash as it goes.
Profile checks keep the residuals of floating point additions for the
same final rounding as Python's `math.fsum`.

Two checks are stricter than Python 0.9.0. Both implementations here check
the receipts calculated by the collection profile. A fall in net receivables
can include a bad debt and would overstate cash collected. Both also stop if
income to date or a carried loss becomes non-finite. Earlier results involving
negative opening receivables or extremely large losses may need checking.

The monthly payroll calculation in both implementations groups events by
obligation and cash month. It counts only items still unpaid at the start
and keeps that opening balance for the statements. Python 0.9.0 could lose
a small liability when subtracting lifetime totals or reversing the first
month. Recheck those forecasts if amounts differed greatly in size.

Both implementations check statement movements and reject material
differences in profit subtotals, GST cash, cash flows, debt, fixed assets, income tax movements
and balance sheet totals. Python 0.9.0 can return a table in some of
these cases. Rust also checks that channel and expense totals, loan
payments and debt totals retain the individual amounts within the same
tolerance. The comparison suite checks each
reported field against the Python tables on shared inputs. It uses the
same two bundled calendar files in both languages.

For monthly scoring the Rust interface requires unambiguous `YYYY-MM`
keys. It sorts both tables by month. The fitting callback supplies forecast
rows directly. It can build them with `cashflow_from_config`.
Comparing saved rows alone cannot prove that a model used only earlier data.

An integer forecast column retains its exact total before conversion to
binary64. Floating columns follow the
[NumPy pairwise reduction](https://github.com/numpy/numpy/blob/main/numpy/_core/src/umath/loops_utils.h.src)
for a contiguous column. Actuals convert each observation before summing.
Both weekly and monthly scores use the same signed error and weight rules.

To measure a monthly collection profile, Rust groups each receipt by the
number of calendar months since issue. Both languages now check the signed
balance of each invoice before accepting its history. Python 0.9.0 could
miss an overpayment by rounding the receipts before subtracting the invoice.
Recheck profiles and weekly predictions based on payments of very different
sizes. Each invoice needs a payment even if its value is below half a cent.

To place an invoice, Rust sorts settlement times once for each customer and
once for the pool. Two binary searches suffice to find the eligible samples.
It keeps the earlier middle observation for even samples. The reforecast
matches previous receipts by name, amount and week. Only one matching
one-off flow leaves the schedule for each placed invoice.

The Rust input uses ISO dates, named fields and finite numbers. Use signed
or unsigned 64-bit integers for exact whole amounts. Reconciliation keeps
the type of the previous reported close. Scoring converts observations to
floating point after reconciliation. Mixed weight totals follow the
[CPython 3.14 summation rules](https://github.com/python/cpython/blob/v3.14.0/Python/bltinmodule.c#L2675-L2747)
on the host platform.

Invoice IDs may be text or integers. Give each printed ID one meaning. As in Python,
an integer and its decimal spelling refer to the same invoice across
forecasts. Use the same type on each historical payment and its invoice.
Rust also refuses incomplete previous placements and dates outside the
calendar before returning a replacement forecast.

The actions calculation expands each recurring flow once. It uses each posting
at most once to match an invoice or bill. Only this match rounds the binary
amount to the nearest cent, with ties to even. The weekly balances retain
the original amounts. Candidates rank by amount and then source.

The collections calculation ranks debtors using unrounded invoice amounts.
For cash it rounds individual postings to cents, adjusts the affected dates
and restores them before testing the next debtor. It counts the first close
even if there are no events that day.

The delay simulation uses the same integer seed and draw order as Python.
Each run visits the first day and dates on which money could move. It keeps
one minimum per run and replays the stream to recover the selected paths.
Only those paths need the full calendar. The simulation works in whole cents.

The comparison uses current source rules, including the limit of 8 alternatives
(3 in the released 0.12.1 wheel), case-insensitive scenario names, opening
overrides and extra weekly amounts.
The checkout comparison runs 667 cases. The wheel comparison runs the same
cases less the cent-exact runway case, which the released wheel predates.
They include surrounding spaces on a scheduled flow name, a disabled metric,
negative actuals and integer weights larger than the exact range of binary64.
The wheel comparison checks 7 older tax and payment amounts explicitly
before comparing the corrected amounts. The checkout uses the corrections
directly.

Single-period reconciliation now sums each mapped target with the same
precision as monthly actuals. The Python checkout and Rust also retain small
amounts when opposing monthly flows cancel in a financial year summary.
The released 0.12.1 wheel can lose a posting or reach a different control
decision in these cases. Check the installed version before comparing results.

Both ledger readers now sum the original decimal postings before converting
each result to a floating point number. This also preserves small differences
between large postings assigned to different targets. Unlike the ledger
reader, the fiscal summary accepts numbers already converted by its caller.
For single-period controls both implementations compare the original
decimal postings with the parsed expected amount before rounding. This
keeps an exact half-cent difference inside the default limit even on large
balances. It also rejects differences just outside the limit that previously
rounded away. Recheck saved controls, especially those with zero tolerance.
The [command notes](rust/README.md) explain the precision of returned values.

The formula check in both source implementations recognises numeric table
headings, Unicode names, quoted sheet names, Excel errors, signed array
entries and percentage powers. Python 0.11.0 can report different literals
in these cases. Custom allowed constants match either sign in both sources.

Run `uv run --locked --extra dev cargo test --locked --release --test python_tables checkout -- --ignored`.
Rust generates the cases and sends them to Python in one batch for the
reference tables. The Rust test runs the command in an empty directory for
each case and checks the output and files.

For the wheel comparison, activate a separate Python 3.14 environment containing
`au-fpa-pack==0.12.1`. Check that `python -I -c "import pyfpa; print(pyfpa.__file__)"`
points into that environment. Run
`cargo test --locked --release --test python_tables wheel -- --ignored`.
Both comparisons need Python, so ordinary Cargo tests leave them out. CI
runs the checkout comparison explicitly.

For supported inputs every weekly value and comparison field must match the
Python result, including ties, missing weeks, optional columns and the order
of additions. The projection preserves the Python binary64 arithmetic. Rounding
to cents between weeks would change some breach dates. This contract covers
projections only. Keep exact settlement and tax calculations in their existing
engines.

The Rust cash forecast reads typed YAML with ISO calendar dates and whole
week numbers and emits JSON. Compare both sets of records with the same JSON
encoder because pandas returns tables and JSON permits several spellings of
a number. Use `cash13-workbook` for a weekly Excel forecast or `model-export`
for an editable monthly workbook.

Workflows that import `pyfpa` use the Python package. Keep the Python
reference available for the skills and for comparison when either
implementation changes.
