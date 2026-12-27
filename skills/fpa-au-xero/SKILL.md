---
name: fpa-au-xero
description: Use when onboarding an Australian company whose books are in Xero - request reports, detect GST-inclusive exports, map chart of accounts and tracking categories, reconcile to BAS and payroll before modelling.
---

# Xero Australia onboarding

Use when a company's accounting system is Xero (AU). The recipe at
`docs/recipes/xero-au.md` is the canonical walkthrough; this skill is
the operating loop.

## Workflow

1. **Request exports** per the recipe: the P&L for the period (monthly
   preferred) GST-EXCLUSIVE, and the balance sheet at the opening date AS
   REPORTED. Xero's tax-exclusive setting applies to sales and purchase
   transactions, not to balance sheet account balances, and the opening cash
   bridge needs the GST and PAYG clearing balances the balance sheet reports.
   Reconcile those control accounts separately. Confirm the P&L basis
   explicitly. Obtain BAS G1 total sales and 1A/1B GST amounts for separate
   reconciliations, following the recipe.
2. **Load and inspect** a CSV saved from the recalculated Excel export with
   `au-fpa-pack xero-report FILE.csv` or `pyfpa.io.xero_au.read_xero_report`.
   For a standard P&L tracking comparison, confirm the source settings and
   use `--tracking-comparison` or Python's `tracking_comparison=True`.
   Reconcile each option and the combined total. Period-like option names
   cannot select the mode. Flag `(untracked)` revenue and cost of sales in
   `by_tracking` before mapping.
3. **Check the GST basis.** Use `--gst-exclusive-control AMOUNT` or Python's
   `detect_gst_inclusive(report, control_total=...)` only with independently
   reconciled GST-exclusive revenue for the same accounts, period and basis.
   If `gst_inclusive` is true, request a GST-exclusive re-export. If it is
   null or absent, establish the basis before modelling. A false result
   is consistent with exclusive revenue. Confirm the report settings and
   reconcile mixed GST treatments separately.
4. **Register + map** via `source-register` / `mapping-register`.
   Standard AU accounts get standard targets: Wages -> opex.wages,
   Superannuation -> opex.super, Payroll Tax -> opex.payroll_tax,
   GST/PAYG clearing -> liability.*. GST-free sales map separately
   (revenue.gst_free) so `monthly-gst` or `pyfpa.au.monthly_gst` gets the right
   taxable share.
5. **Reconcile**: `reconcile-source` must pass. Then 2 AU ties:
   (a) P&L revenue versus BAS G1, reconciling GST basis and timing, with GST
   on sales tied separately to 1A; (b) wages/super/payroll tax vs
   `payroll-forecast` or `pyfpa.au.payroll_forecast` for a matching month. Record
   differences as corrections, not adjustments in the fixture.
6. **Budget** (optional): read a Budget Manager budget from the Accounting API with
   `pyfpa.io.xero_budget.read_xero_budget`, from saved `GET /Budgets/{BudgetID}` and `GET /Accounts`
   responses. Include archived accounts and compare `budget.periods` with the months requested before
   applying steps 3 to 5. The Australian Demo Company check on 27 December 2026 matched all 10 monthly
   net results for an `OVERALL` budget. The API omitted 2 leading months that the CSV showed as zero.
   The new Budgets tool (`CreatedIn: XERO_ANALYTICS`), GST on budgets seeded from actuals and `TRACKING`
   budgets remain unverified. Check `gst_inclusive` against monthly GST-exclusive controls and treat
   `None` as unresolved. See the recipe for export and MCP limits.
7. **Connector** only for recurring pulls: `connector-scaffold` from
   the redacted fixture, `connector-validate` as the fixture-mode
   contract test, live OAuth 2.0 PKCE implemented per company with
   host-managed credentials. Register its pulls as their own source with
   `--kind api` and repeat the mappings for that source ID; hand exports stay
   `accounting_system` under their own ID.

## Pitfalls

- Never commit a real client export; fixtures must be synthetic or
  confirmed-safe redactions. House rule, no exceptions.
- The report layout Xero exports from Reports carries no account codes
  unless the report is set to show them (`Sales (200)`), writes
  expenses and liabilities as positive natural balances, and adds
  comparative columns the reader ignores. `read_xero_report` finds the
  header by name, drops section, subtotal and derived rows and
  normalises signs; export one period per file and never read the
  `.xlsx` totals outside Excel (formula cells cached at 0).
- Duplicate account names across tracking splits are normal; the
  parser sums them by account. `reconcile-source` still flags
  duplicates in single-account-column exports.
- Balance-sheet clearing accounts drive the GST/PAYG cash bridge in
  the 13-week model; an unreconciled clearing balance means the BAS
  forecast week is a guess.
- Data pulled through the Xero API stays API data under Xero's developer
  terms, raw or processed, and may not train, fine-tune, adapt or enhance
  AI models, predictive analytics tools included. Before
  `fpa-backtest-learn`, `fpa-research-loop` or `fpa-portfolio-learn` uses
  an `api` Xero source, have the owner confirm and record under
  `.fpa/decisions/` that the current terms and the app's approved use case
  have been checked, including the AI-model restriction, as the recipe's
  Connector section sets out.

## Verification

- `pytest tests/test_io_xero_au.py tests/test_io_xero_budget.py`
- One historical month end-to-end: fixture -> mapping -> reconcile ->
  payroll/GST tie-out -> record evidence in `.fpa/research/`.
