## Agent toolbelt CLI

The `openfpa` command is an interface for Codex, Claude
Code, and other capable coding agents. It emits JSON, performs deterministic
workspace operations, and leaves reasoning and conversation to the host agent.

The command set is:

```text
openfpa init
openfpa inspect-data
openfpa status
openfpa source-profile
openfpa source-register
openfpa source-list
openfpa mapping-register
openfpa mapping-list
openfpa reconcile-source
openfpa connector-scaffold
openfpa connector-list
openfpa connector-validate
openfpa intake-next
openfpa intake-record
openfpa doctor
openfpa entrypoint-list
openfpa entrypoint-register
openfpa correction-record
openfpa correction-list
openfpa scorecard-render
openfpa experiment-list
openfpa context-pack
openfpa onboarding-render
openfpa model-export
openfpa cash13
openfpa cash13-briefing
openfpa cash13-from-export
openfpa mcp-serve
openfpa model-assumptions
```

In a source checkout without the `openfpa` console script installed, every
command also works as `python3 -m pyfpa.cli <command>`. See
[`AGENTS.md`](../AGENTS.md) for the annotated command list.

All commands return a versioned JSON envelope. Exit code `0` means success, `1`
means the requested operation or a diagnostic check failed, and `2` means the
command arguments were invalid.

`intake-record` writes one sourced fact to `.fpa/intake.md`. Generated company
workflows are published in `.fpa/models/entrypoints.yaml` with
`entrypoint-register`. The registry lets an agent discover the tested command,
working directory, inputs, and outputs. Registration does not execute the
command.

```bash
openfpa source-register . \
  --source-id monthly-pl \
  --kind local_file \
  --location data/monthly-pl.csv \
  --entity "Acme Inc." \
  --currency USD \
  --period 2026-05 \
  --extraction-method "Controller export from the accounting system"

openfpa mapping-register . \
  --source-id monthly-pl \
  --source-value "Product Revenue" \
  --target income_statement.product_revenue

# --expected-json is required: reviewed target-to-total control figures from an
# independent source. Mapping coverage alone does not reconcile the export.
openfpa reconcile-source . \
  --source-id monthly-pl \
  --account-column Account \
  --amount-column Amount \
  --expected-json '{"income_statement.product_revenue": 100000}'

# An unpivoted table, one row per account and month (YYYY-MM), for income
# statement flows or balance sheet balances: --period-column maps every month
# through the same rules and reports each target's total by month. It fails on
# a repeated account and month, an unmapped account or a month missing between
# the first and last, and takes no --expected-json.
openfpa reconcile-source .   --source-id gl-actuals   --account-column account_id   --period-column period   --amount-column amount

openfpa connector-scaffold . \
  --name accounting-pl \
  --source-id monthly-pl \
  --description "Pull and normalize the monthly P&L" \
  --auth-method host_environment \
  --fixture fixtures/redacted-monthly-pl.csv

openfpa connector-validate . --name accounting-pl

openfpa intake-record . \
  --key business_model \
  --answer "Commercial coffee roasting" \
  --source-type user

openfpa entrypoint-register . \
  --name forecast \
  --kind forecast \
  --description "Run the approved monthly forecast" \
  --command-json '["python3", "models/generated/run_forecast.py"]' \
  --input data/actuals.csv \
  --output output/forecast.xlsx
```

`connector-scaffold` creates:

```text
connectors/generated/accounting-pl/
|-- connector.yaml
|-- connector.py
|-- run.py
|-- README.md
`-- fixtures/source.csv
```

The scaffold requires a registered source, complete mappings, and a redacted
CSV fixture with no duplicate or unmapped accounts. It stores golden mapped
totals in `connector.yaml`. `connector-validate` parses the fixture in-process
through the closed `account-amount-csv` adapter and reconciles it against those
totals. It does not import or run bundle code, and it does not contact a live
system.

The account-and-amount reader also refuses duplicate or unnamed column headings,
extra row fields and non-blank rows without an account. The generated connector applies
the same checks. Entirely blank rows and declared metadata columns remain valid;
amounts containing thousands separators need CSV quotes.

The generated `extract_live()` function intentionally fails until the agent
implements host-authenticated access. After the live path has its own
fixture-backed tests and safe failure behaviour, register the recurring command
with `entrypoint-register --kind connector`.

`scorecard-render` rebuilds `.fpa/scorecard.md` from the snapshots and replaces
the file without asking, so keep your own notes elsewhere.

### 13-week cash config from accounting exports

`openfpa cash13-from-export` writes a Cash13Config YAML file from accounting
exports, so the 13-week forecast starts from the books rather than a
hand-written config:

- opening cash: the sum of the `--bank-account` codes or names in the
  `--balance-sheet` export (either layout `read_xero_report` reads), as at the
  day before `--window-start`. The report layout prints its date in the heading
  of the column read, and a title row stating 'As at' a different day is
  refused; a flat `Code,Account,Amount` file prints none, so give it
  with `--balance-sheet-date`, and the assumptions say it was supplied rather
  than read. A balance sheet at any other date, a supplied date that conflicts
  with the printed one, a heading that is a month or year rather than a day, or a
  flat file without `--balance-sheet-date` is refused before anything is written;
- receipts and payments: one flow per line of the optional `--receivables` and
  `--payables` aged exports, in the week of its due date. An overdue line lands
  in week 1 and a line due after the window is left out;
- ledger comparison: name the control accounts with `--receivables-account` and
  `--payables-account`, and each listing's total is compared, rounded half-even
  to the cent, with their balance on the balance sheet. A difference does not
  stop the forecast. The briefing and the workbook name the accounts, both
  totals and the gap. When an aged export is supplied and you name no control
  account for it, the assumptions say that the listing was not compared;
- BAS: the balance of the `--bas-account` codes or names (GST, PAYG withholding
  and PAYG instalment liabilities) is paid on the quarterly BAS due date for the
  quarter ending on the balance sheet date, or banked that day as a refund. A
  balance sheet date that is not a quarter end is refused.

The forecast runs `--weeks` weeks (default 13, 1 to 52), and `--out` must end
in `.yaml` or `.yml`. A balance sheet in the `Code,Account,Amount` layout must
carry liabilities as negatives (the report layout's liability sections are
negated as they are read): a negative BAS balance is paid and a positive one is
banked as a refund.

An aged export is a CSV whose first row is its headings. It needs one column of
each of these, matched without case, underscores or extra spaces; other columns
are not read:

| Field | Accepted headings |
| --- | --- |
| contact | Contact, Customer, Supplier |
| number | Invoice Number, Invoice, Bill Number, Bill |
| due date | Due Date (YYYY-MM-DD or DD/MM/YYYY) |
| amount due | Amount Due, Balance Due, Due, Outstanding |

Nothing is guessed. A missing or repeated field, a blank cell (such as a title
or total row), an amount due that is not above 0 (apply credit notes first), a
number repeated for one contact, an unreadable date or an account the balance sheet does not
hold is refused: an export error names the file, line and value, and a balance
sheet error names the account. Payroll and super guarantee are
derived only with `--payroll`, and loan repayments only with `--loans`. Other recurring
costs are not derived. The YAML opens with a comment listing
each assumption made, and the JSON summary returns the same sentences in
`assumptions`. An existing output file is never replaced.

### What the export step infers and cannot know

It reads what the files say and nothing else. It infers:

- Timing from the due date alone. Every receivable and payable is taken as
  settled in full in the week it falls due, and an overdue line in week 1. It
  cannot know when a customer really pays, part payments, early payment
  discounts or a supplier's late payment. Edit the `start_week` of a flow in the YAML to
  test slower payers.
- The tax in each amount as exported. GST is not split per invoice. It enters
  only through the balance of the `--bas-account` accounts, paid once on the
  original quarterly due date. Monthly reporters, a payment plan or a lodgement
  extension are not modelled, and only one BAS (the quarter ending on the
  balance sheet date) is derived: a window that spans a later quarter end gets
  no BAS for it. A BAS date past the verified holiday and due date schedule is
  refused.
- Opening cash as the ledger balance of the named bank accounts the day before
  `--window-start`: unpresented cheques and unreconciled items are not
  adjusted.

It does not derive, and the YAML must be edited to hold: payroll and super
guarantee unless you pass `--payroll`, loan and lease repayments unless you pass
`--loans` (a loan on the balance sheet is not read),
income tax and PAYG instalments not held in a named BAS account, owner
drawings, capital purchases, and sales or purchases not yet invoiced. The
config accepts recurring flows for these (`recurrence`, `end_week`), and
`facility_limit` and `headroom_buffer` are left unset. Amounts are read as plain
numbers with no currency: a foreign currency account or invoice is summed
unconverted, so convert it to Australian dollars before exporting.

From the Lumbridge Services example, as at 30 September 2026:

```bash
openfpa cash13-from-export . \
  --balance-sheet examples/lumbridge-services/data/xero_bs.csv \
  --bank-account 090 --window-start 2026-10-01 --balance-sheet-date 2026-09-30 \
  --receivables examples/lumbridge-services/data/aged-receivables.csv \
  --payables examples/lumbridge-services/data/aged-payables.csv \
  --receivables-account 620 --payables-account 800 \
  --bas-account GST --bas-account 826 \
  --out cash13.yaml
```

Opening cash is 30,000. The 2 receivables (66,000) land in weeks 2 and 3, the
2 supplier bills (13,200) in week 1, and GST of 12,600 with PAYG withholding of
5,000 (17,600) on 28 October 2026, week 4. `tests/test_cash13_exports.py`
asserts these flows.

### 13-week cash workbook and scenario compare

`openfpa cash13 <folder> --config cash13.yaml --out cash13.xlsx [--scenarios scenarios.yaml] [--overwrite]`
builds the 13-week forecast workbook (`Forecast` sheet) and emits JSON with
`closing_cash` and `runway`. Pass `--scenarios` with a YAML file holding a
top-level `scenarios:` list of up to 8 named overrides (`receipts`,
`disbursements`, `add_receipts`, `add_disbursements`, `extra_receipts`,
`extra_payments` or `opening_cash`) to add a `Scenarios` sheet and return
`scenarios` comparing the base and each scenario side by side with
`ending_cash` and `min_week`. An existing `--out` is refused as `invalid_cash13`
unless `--overwrite` is passed. `model-export` follows the same rule and
reports `export_failed`. With `min_liquidity` set, `runway` also gives
`first_min_liquidity_breach_week` and `min_liquidity_breach_weeks`: the weeks
headroom, or closing cash without a facility, is below that floor. The workbook
and the briefing show the same weeks.

A configuration can hold `notes`, a list of things the reader must check. The
command output, the MCP reply, the briefing and a `Notes` sheet repeat them.
`cash13-from-export` adds one for each aged listing that differs from its control
account, and one for each super payment it treats as paid before
opening although the law may give it a due date inside the forecast. Add the
amount as a payment if it is still unpaid. Its last note gives the date of the
exports and says which recurring costs are not derived. Delete that note once the configuration includes them.

### 13-week cash briefing

`openfpa cash13-briefing <folder> --config cash13.yaml --out briefing.html [--title "..."] [--overwrite]`
writes the same forecast and `runway` as one self-contained HTML file that prints
on A4: opening and closing cash, the lowest week, each week's receipts,
disbursements, net movement and closing cash (and headroom with a
`facility_limit`), the weeks below zero and, with a facility, the weeks below
`headroom_buffer`, and the 5 largest inflow and outflow lines by total in the
window (ties by name) with an 'Other lines' row for the rest, so each table sums
to total receipts or disbursements. The page has inline CSS
only, no script and a Content-Security-Policy that loads nothing; every label is
HTML-escaped, and the same config gives the same bytes. An existing `--out` is
refused as `invalid_cash13` unless `--overwrite` is passed; errors name a file
by its path in `<folder>` or its name. A config with a sub-cent amount is refused as
`invalid_cash13`, naming the field, so every table foots. The MCP server does not expose it.

### Receipts backtest

`openfpa cash13-backtest <folder> --paid-invoices paid-invoices.csv --paid-receipts paid-receipts.csv --as-of 2026-09-01 [--as-of ...] [--weeks 13]`
runs `pyfpa.cash13.backtest.backtest_receivables` on paid history read as
`cash13-from-export` reads `--paid-invoices` (`invoice`, `customer`,
`issued_on`, `due_on`, `amount`) and `--paid-receipts` (`invoice`,
`received_on`, `amount`). At each `--as-of` cutoff, the invoices open then are
predicted from history cleared before it. The JSON `summary` scores
`predicted_receipts` and the `due_date` baseline (`mae_days`,
`weighted_mae_days`, `median_abs_error_days`, `bias_days`,
`within_1_week_rate`, `weekly_cash_mae`); a metric with no observations is
`null`. `weekly_comparison` lists each cutoff's weeks with actual, predicted
and due-date amounts. An unreadable file, a duplicate cutoff or `--weeks`
outside 1 to 52 is refused as `invalid_backtest`; a date that is not ISO is a usage error.

### Local MCP server

`openfpa mcp-serve <folder>` speaks the Model Context Protocol over stdin and
stdout (newline-delimited JSON-RPC 2.0, the initialize handshake of revisions
2024-11-05 to 2025-11-25, and revision 2026-07-28 through `server/discover` and
the version in each request's `_meta`) until stdin closes. It opens no network port. Every
path a tool reads or writes must resolve inside `<folder>`: an absolute path, a
`..` that climbs out or a symbolic link that leads out is refused.

- `cash13_workbook` takes `config` (a Cash13Config YAML file) and `out` (an
  `.xlsx` path), writes the 13-week direct-method forecast with
  `forecast_to_excel` and returns the cash trough, its week, closing cash and
  every week below zero (`runway_summary`). With an optional `export` object
  (`balance_sheet`, `bank_accounts`, `window_start`, and optionally
  `balance_sheet_date`, `receivables`, `payables`, `receivables_accounts`,
  `payables_accounts`, `bas_accounts` and `weeks`), it first writes
  `config` from those exports as `cash13-from-export` does, and returns the
  derivation under `derived`. With an optional `scenarios` path (a YAML file
  of up to 8 named scenarios overriding flows, `extra_receipts`,
  `extra_payments` or `opening_cash`), it adds a `Scenarios` sheet and returns
  `scenarios` side by side with closing cash (`ending_cash`) and the lowest
  week (`min_week` and `min_cash`). Each export and scenario path is confined
  like `config`, and an existing `config` is never replaced. An existing `out`
  is refused unless `overwrite` is `true`.
- `cash13_backtest` takes `paid_invoices` and `paid_receipts` CSV paths,
  `as_of_dates` (a list of `YYYY-MM-DD` cutoffs) and an optional `weeks`
  (1 to 52, default 13), and returns what `cash13-backtest` returns. It writes nothing.
- `variance_summary` takes `model` and `actual` objects of line name to amount
  and an optional `tolerance` (default 0.01) and returns `reconcile`'s lines,
  the lines outside tolerance, the line with the largest absolute variance and
  the net variance. A percentage against a zero actual is `null`.
  `tolerance` is a proportion of the actual, not dollars: 0.01 is 1%, so 100,900
  modelled against an actual of 100,000 is within the default. `openfpa reconcile-source`
  is stricter: its `--tolerance` is also a proportion but defaults to 0, and its
  `--abs-tolerance` defaults to 0.005 in currency units.

A tool that refuses its arguments returns a result with `isError: true` and the
reason, so the agent can correct the call. Register it with a client as a stdio
server whose command is `openfpa mcp-serve /path/to/folder`.
