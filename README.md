<p align="center">
  <picture>
    <source media="(max-width: 600px) and (prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/ryanduguid/OzFPA/main/.github/assets/banner-phone-light.svg">
    <source media="(max-width: 600px)" srcset="https://raw.githubusercontent.com/ryanduguid/OzFPA/main/.github/assets/banner-phone.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/ryanduguid/OzFPA/main/.github/assets/banner-light.svg">
    <img src="https://raw.githubusercontent.com/ryanduguid/OzFPA/main/.github/assets/banner.svg" width="100%" alt="AU FP&amp;A. Cash, budgets and variance on Australian 30 June years. Pixel art of a bar chart with a rising arrow beside the AU FP&amp;A wordmark in slab-serif block letters.">
  </picture>
</p>

<div align="center">

[![tests](https://github.com/ryanduguid/OzFPA/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/ryanduguid/OzFPA/actions/workflows/ci.yml)
[![Codecov](https://codecov.io/gh/ryanduguid/OzFPA/graph/badge.svg)](https://codecov.io/gh/ryanduguid/OzFPA)
[![Mutation score (AU calendar cases)](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2Fryanduguid%2FOzFPA%2Fmain%2F.github%2Fmutation-score%2Fbadge.json)](.github/mutation-score/report.md)<br>
[![SonarCloud](https://sonarcloud.io/api/project_badges/measure?project=ryanduguid_au-fpa-pack&metric=alert_status)](https://sonarcloud.io/summary/new_code?id=ryanduguid_au-fpa-pack)
[![Codacy code quality](https://app.codacy.com/project/badge/Grade/04c98b58f66e4339b598720a05aa6bc7)](https://app.codacy.com/gh/ryanduguid/OzFPA/dashboard)
[![CodeQL](https://github.com/ryanduguid/OzFPA/actions/workflows/codeql.yml/badge.svg?branch=main)](https://github.com/ryanduguid/OzFPA/actions/workflows/codeql.yml)
[![dependency status](https://deps.rs/repo/github/ryanduguid/OzFPA/status.svg)](https://deps.rs/repo/github/ryanduguid/OzFPA)<br>
[![SLSA build provenance](https://raw.githubusercontent.com/ryanduguid/OzFPA/main/.github/assets/badges/slsa.svg)](https://github.com/ryanduguid/OzFPA/attestations)
[![OpenSSF Scorecard](https://raw.githubusercontent.com/ryanduguid/.github/badges/ryanduguid/OzFPA.svg)](https://scorecard.dev/viewer/?uri=github.com/ryanduguid/OzFPA)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/15426/badge)](https://www.bestpractices.dev/projects/15426)
[![VirusTotal](https://raw.githubusercontent.com/ryanduguid/OzFPA/main/.github/assets/badges/virustotal.svg)](https://github.com/ryanduguid/OzFPA/releases/latest)
[![Socket Badge](https://socket.dev/api/badge/pypi/package/au-fpa-pack)](https://socket.dev/pypi/package/au-fpa-pack)<br>
[![PyPI](https://badgen.net/pypi/v/au-fpa-pack?label=pypi&color=66023C&labelColor=000000)](https://pypi.org/project/au-fpa-pack/)
[![python: 3.14+](https://raw.githubusercontent.com/ryanduguid/OzFPA/main/.github/assets/badges/python.svg)](https://www.python.org/)
[![licence: Apache-2.0](https://raw.githubusercontent.com/ryanduguid/OzFPA/main/.github/assets/badges/licence.svg)](LICENSE)
[![Oz Fpa on AI Agents Listing](https://aiagentslisting.com/oz-fpa/badge.svg)](https://aiagentslisting.com/mcp/oz-fpa)

[Worked example](#worked-example) · [Package](#package) · [Skills](#skills) · [Scope and limits](#alternatives-and-scope) · [Questions](#frequently-asked-questions) · [Licence](#licence)

</div>

> [!IMPORTANT]
> **Licence and attribution:** Copyright 2026 Ryan Duguid (`https://github.com/ryanduguid`). Original work in this repository is licensed under `Apache-2.0` (`LICENSE` and `NOTICE`, which preserves upstream `openfpa` MIT attribution). Redistributions of copies or derivative works are required under Apache-2.0 section 4 and the MIT terms to include `LICENSE` and Guiderail's MIT notice, retain applicable copyright notices, `SPDX-License-Identifier` headers and a readable copy of `NOTICE` contents, and mark changed files. When citing or linking, please credit Ryan Duguid and link to `https://github.com/ryanduguid/OzFPA` (see [`AGENTS.md#reusing-this-code`](AGENTS.md#reusing-this-code)).

OzFPA is an open source cash flow forecasting and FP&A (financial planning and analysis) tool for Australian accountants and analysts. It turns a company's own accounting exports into a 13-week cash forecast in Excel, with BAS on its quarterly due date. It extends [openfpa](https://github.com/JeffBrines/openfpa), by Guiderail.

- **Australian timing:** 30 June financial years, Xero AU account mapping, GST and BAS cash timing and payroll on-costs.
- **More than cash:** monthly, weekly and daily cash forecasts, a three-way monthly forecast (profit and loss, balance sheet and cash flow, with GST and payroll liabilities paid on their due dates) and a management briefing.
- **Visible assumptions:** every assumption is declared in a file you can read, and the funding decision stays with a person.
- **Local:** calculations run on your computer, from a command line, a local MCP server or 17 agent skills.
- **Simple to try:** `python -m pip install au-fpa-pack` on Python 3.14 or newer, or download the [Excel example](#worked-example). Ryan Duguid's work is Apache-2.0 and the upstream code is MIT.

**Start here:** [the worked Lumbridge case](https://github.com/ryanduguid/OzFPA/blob/main/examples/lumbridge-services/README.md) ·
[setup](https://github.com/ryanduguid/OzFPA/blob/main/docs/installation.md) ·
[Australian scope and source dates](https://github.com/ryanduguid/OzFPA/blob/main/docs/australian-pack.md) ·
[the case explained on the web](https://duguid.com.au/examples/profit-vs-cash-flow/)

Run the [native cash planning commands](https://github.com/ryanduguid/OzFPA/blob/main/rust/README.md#reconcile-cash-plans)
without Python. From a source checkout, `cargo run --locked --example utility_demo`
reconciles the fictional invoice book and shows why the change in ledger
revenue is $50 below the amount explained by jobs and prices.

Source examples also cover [refreshing the cash forecast from actuals](https://github.com/ryanduguid/OzFPA/blob/main/examples/lumbridge-services/RECURRING.md),
[passing the opening balances to close controls](https://github.com/ryanduguid/OzFPA/blob/main/examples/lumbridge-services/CLOSE-HANDOFF.md),
[tracing WIP into project cash](https://github.com/ryanduguid/OzFPA/blob/main/examples/job-to-cash/README.md) and
[separating restricted cash](https://github.com/ryanduguid/OzFPA/blob/main/examples/restricted-cash/README.md).

Continue with the [3-month close simulation](https://github.com/ryanduguid/OzFPA/blob/main/examples/quarter-close/README.md),
[supplier payment plans](https://github.com/ryanduguid/OzFPA/blob/main/examples/creditor-cash/README.md),
[grant-to-cash handoff](https://github.com/ryanduguid/OzFPA/blob/main/examples/restricted-cash/GRANT-HANDOFF.md) and
[Ridgeline receipt-delay and hiring sensitivities](https://github.com/ryanduguid/OzFPA/blob/main/examples/ridgeline/README.md).

## Worked example

The Lumbridge worked example is synthetic, and a human approves the assumptions and funding decision.

**Input:** [Lumbridge Services' fabricated records](https://github.com/ryanduguid/OzFPA/tree/main/examples/lumbridge-services/data/), NSW payroll assumptions and dated customer receipts and payments for October to December 2026.

Lumbridge Services is a fictional Newcastle maintenance business. Its Varrock and Falador service lines are Old School RuneScape references; no game knowledge is needed. All amounts are AUD.

**Try it without Python:** [download the Excel workbook](https://duguid.com.au/assets/examples/lumbridge/lumbridge.xlsx), or [get the sample pack with its source files](https://duguid.com.au/assets/examples/lumbridge/lumbridge-sample-pack.zip). Use desktop Excel with automatic calculation. [Read the case and compare both scenarios](https://duguid.com.au/examples/profit-vs-cash-flow/) in your browser before opening the file.

To reproduce it from a clone, use Python 3.14 and the locked development environment:

```bash
uv sync --locked --extra dev
uv run --locked --extra dev python examples/lumbridge-services/models/generated/lumbridge.py
```

**Output:** `briefing.md`, `lumbridge.xlsx`, monthly and cash schedules in `examples/lumbridge-services/output/`.

The briefing, the monthly and cash schedules and the JSON summary from that run are committed under `examples/lumbridge-services/output/`, so the result can be read without installing anything; the workbook is rebuilt locally. A rendered chart of the 13-week cash line with the 45-day delay, exported from the workbook in Excel, is on the site at <https://duguid.com.au/assets/examples/lumbridge/cash-preview.png> with its capture record.

| Forecast measure | Receipt on time | Receipt 45 days late |
| --- | ---: | ---: |
| Quarter revenue | $180,000.00 | $180,000.00 |
| Quarter profit before income tax | $35,957.55 | $35,957.55 |
| October closing cash | $32,040.00 | ($11,960.00) |
| Lowest daily closing cash | $16,800.00 | ($25,160.00) |
| December closing cash | $67,320.00 | $67,320.00 |

**Human decision:** Can the business meet its next payments if a customer pays late, and should the owner defer discretionary equipment spending?

In desktop Excel, change `Assumptions!B2` from 0 to 45. This delays one $44,000 receipt and creates a $25,160 cash shortfall on 6 November without changing profit. Restore 0 after use. The workbook supports only whole-day receipt delays from 0 to 120; CSVs and briefing text are fixed exports.

Read the [assumptions and limits](https://github.com/ryanduguid/OzFPA/blob/main/examples/lumbridge-services/README.md) before using the example. This synthetic case does not establish client outcomes or forecast accuracy, and the commands above create files without establishing native Excel recalculation.

[Harbour Light](https://github.com/ryanduguid/OzFPA/blob/main/examples/harbour-light/README.md) provides a separate Victorian wholesale example with FY2027 reporting and quarterly BAS cash timing; [other examples](https://github.com/ryanduguid/OzFPA/blob/main/docs/examples.md) use synthetic and public data.

## Package

The [Rust library and command](https://github.com/ryanduguid/OzFPA/blob/main/rust/README.md) project weekly cash, estimate
invoice receipt dates and roll forecasts forward as actuals arrive. They also
compare scenarios, simulate delays and rank actions for weeks with a cash
shortfall. For monthly cash, build a forecast from an entity configuration,
move a receipt between months or score the forecast against actuals.
Inspect the underlying schedules or produce profit and loss, balance sheet
and cash flow statements with optional GST and payroll. The Rust library
can reserve the final months before fitting a model. The command returns JSON
without Python. Build from this checkout with
`cargo install --locked --path .`. See [the supported inputs and checks](https://github.com/ryanduguid/OzFPA/blob/main/PORTING.md).

**Package lifecycle:** published. The distribution is `au-fpa-pack`, the import is `pyfpa` and the command is `openfpa`. See [PyPI](https://pypi.org/project/au-fpa-pack/) for published versions. Clone the repository for development.

On Python 3.14 or newer, run `python -m pip install au-fpa-pack`. Never install the PyPI distribution named `pyfpa`: it is an unrelated project that also installs a top-level `pyfpa` package.

### Connect a local MCP client

See the [OzFPA listing on Glama](https://glama.ai/mcp/servers/ryanduguid/OzFPA).

Install the release that includes the stdio server with
`python -m pip install au-fpa-pack==0.21.1`. Configure the client's command
as `openfpa` and its arguments as `mcp-serve` and the absolute path to an
existing working folder. To launch the server manually from that folder,
run `openfpa mcp-serve .`. The client sends one JSON-RPC message per line
on standard input.

Version 0.21.1 negotiates `2025-11-25`, `2025-06-18`, `2025-03-26` and
`2024-11-05` through `initialize`. An unknown version receives an offer of
`2025-11-25`. Versions 0.9.0 and later also answer revision `2026-07-28`, which
has no handshake: `server/discover` lists the supported revisions, each request
names its revision in `_meta`, and a revision the server lacks gets error
`-32022` with that list. `tools/list` exposes `cash13_workbook`,
which writes a 13-week cash forecast workbook under the working folder,
`cash13_backtest`, which scores predicted receipt timing on paid history, and
`variance_summary`, which summarises supplied budget and actual figures.

### From an accounting export to the 13-week workbook

In `au-fpa-pack` 0.10.0 and later, `openfpa cash13-from-export` derives the 13-week cash config from a balance
sheet export and aged receivables and payables exports: opening cash from the
named bank accounts, each receivable and payable in the week it falls due and,
when you name BAS accounts, the BAS on its quarterly due date. Every assumption is written at the top of
the YAML file and returned in the JSON summary, and a required field heading it
cannot map is refused by name. Through MCP, pass the same inputs as `export` to
`cash13_workbook` to go from the exports to the workbook in one call:

```json
{"config": "cash13.yaml", "out": "cash13.xlsx",
 "export": {"balance_sheet": "xero_bs.csv", "bank_accounts": ["090"],
            "window_start": "2026-10-01", "balance_sheet_date": "2026-09-30",
            "receivables": "aged-receivables.csv",
            "payables": "aged-payables.csv", "bas_accounts": ["GST", "826"]}}
```

`xero_bs.csv` is a flat `Code,Account,Amount` file, which prints no date, so
`balance_sheet_date` is supplied by you and the assumptions say so; a report-layout
balance sheet prints its own. With the Lumbridge Services files in the server folder, this writes
`cash13.yaml` and a workbook closing at 65,200: 30,000 opening cash, 66,000 of
receipts, 13,200 of supplier bills and a 17,600 BAS on 28 October 2026. The
[CLI reference](https://github.com/ryanduguid/OzFPA/blob/main/docs/cli-reference.md#13-week-cash-config-from-accounting-exports)
gives the accepted headings and refusals.

To write the workbook from the CLI or compare scenarios side by side, run
`openfpa cash13 . --config cash13.yaml --scenarios scenarios.yaml --out cash13.xlsx`
or pass `"scenarios": "scenarios.yaml"` to `cash13_workbook`. A scenarios YAML
file holds up to 8 named scenarios overriding existing flows, `extra_receipts`,
`extra_payments` or `opening_cash`; OzFPA adds a `Scenarios` sheet beside
`Forecast` and returns the base and each scenario with closing cash (`ending_cash`)
and the lowest week (`min_week` and `min_cash`). From 0.20.0, an existing workbook is
kept unless you pass `--overwrite`, or `"overwrite": true` through MCP.

### Backtest receipt timing

`openfpa cash13-backtest` checks how well receipts predicted from payment history
would have done at past cutoffs, against the due-date baseline. Each `--as-of` date
predicts the invoices open then from history cleared before it. On the synthetic
fixtures, where every invoice is paid 14 days late:

```console
$ openfpa cash13-backtest . --paid-invoices tests/fixtures/cash13-backtest/paid-invoices.csv \
    --paid-receipts tests/fixtures/cash13-backtest/paid-receipts.csv --as-of 2026-09-01 --weeks 4
```

returns JSON whose `summary` includes, for each method:

```json
"due_date":           {"mae_days": 14.0, "bias_days": -14.0, "within_1_week_rate": 0.0, "weekly_cash_mae": 2000.0},
"predicted_receipts": {"mae_days": 0.0,  "bias_days": 0.0,   "within_1_week_rate": 1.0, "weekly_cash_mae": 0.0}
```

`weekly_comparison` gives each week's actual, predicted and due-date amounts. Through
MCP, call `cash13_backtest` with `paid_invoices`, `paid_receipts`, `as_of_dates` and
`weeks`; it writes nothing.

### Cash briefing

`openfpa cash13-briefing . --config cash13.yaml --out briefing.html` writes the
13-week forecast as one HTML file to open, print on A4 or email: opening and
closing cash, the lowest week, each week's net movement and closing cash, the
weeks below zero and, with a facility, the weeks below the headroom buffer, and
the largest inflow and outflow lines with an 'Other lines' row so each table
sums to the window's total. It loads nothing and runs no script,
and the same config gives the same file. `--title` sets the heading; an existing
file is kept unless you pass `--overwrite`.
It refuses a config with a sub-cent amount, naming the field, so every table foots.

## Skills

The OzFPA [`skills/`](https://github.com/ryanduguid/OzFPA/tree/main/skills/) folder holds 17 skills. Sixteen are the pack's own, grouped by what
they are for:

- **Australian rules:** `fpa-au-drivers`, `fpa-au-gst-bas`, `fpa-au-payroll`, `fpa-au-xero`
- **Onboarding and building:** `fpa-learn-business`, `fpa-configure-actuals`, `fpa-scaffold-model`, `fpa-excel-model`
- **Running the month:** `fpa-monthly-close`, `fpa-cash-runway`, `fpa-board-briefing`, `fpa-cfo-judgment`
- **Learning from outcomes:** `fpa-capture-correction`, `fpa-backtest-learn`, `fpa-research-loop`, `fpa-portfolio-learn`

The seventeenth, [`skills/generated/sku-profitability`](https://github.com/ryanduguid/OzFPA/blob/main/skills/generated/sku-profitability/SKILL.md),
is the worked example of a company-specific skill the workflow writes, not a
skill the pack ships for every company.

[`.claude-plugin/plugin.json`](https://github.com/ryanduguid/OzFPA/blob/main/.claude-plugin/plugin.json) declares the
repository as the `au-fpa-pack` plugin, at the package's version, licensed `Apache-2.0 AND MIT` (the MIT part is Guiderail's upstream work). The repository is
also its own marketplace, so Claude Code installs the skills with:

```text
/plugin marketplace add ryanduguid/OzFPA
/plugin install au-fpa-pack@au-fpa-pack
```

## Alternatives and scope

Choose OzFPA for local Australian cash, GST, BAS and tax-timing modelling from records a firm supplies. It does not fit if you want live bank feeds, a hosted service with user accounts or a forecast without reviewing assumptions. A general spreadsheet may suit a one-off forecast with few lines.

`cash13-from-export` does not derive every recurring cost, and the YAML it writes makes the
cash briefing and workbook say which ones are missing.

- [openfpa](https://github.com/JeffBrines/openfpa): the upstream workbench, for work that needs no Australian rules.
- **Offline receipts, actions and reforecasting:** `predicted_receipts` times open invoices from observed customer payment lag, `risk_week_actions` ranks debtor-chase and payment-timing levers (never facility draws), `weekly_actuals_score` checks closed weeks against actuals, and `reforecast_from_actuals` rolls the 13-week forecast forward without nightly polling or live bank feeds.
- **Budgets and BAS timing:** `pyfpa.io.xero_budget` reads 2 saved JSON responses from Xero's Accounting API (`GET /Budgets/{BudgetID}` and `GET /Accounts`) without credentials or network calls. The budget feeds BAS, PAYG, FBT and payment dates adjusted for public holidays. The [Xero recipe](https://github.com/ryanduguid/OzFPA/blob/main/docs/recipes/xero-au.md#budget-from-the-xero-api) records the Australian Demo Company check and its limits.

<details>
<summary>Kernel packages, upstream workbench and reference</summary>

## Kernel packages and how each is reached

The CLI and the skills reach 3 OzFPA kernel packages:

| Package | What it is for | How it is reached |
| --- | --- | --- |
| `pyfpa/memory` | Company memory on disk: the `.fpa/` workspace, intake, sources, mappings, connectors, corrections, experiments, entrypoints and the retrieval index. | The `openfpa` CLI. Every workspace command in the [CLI reference](https://github.com/ryanduguid/OzFPA/blob/main/docs/cli-reference.md) goes through it. |
| `pyfpa/research` | The champion and challenger loop: a company objective, scored epochs and a model registry that only a recorded human approval changes. | `openfpa status` reads the model registry. The loop itself runs from [`skills/fpa-research-loop`](https://github.com/ryanduguid/OzFPA/blob/main/skills/fpa-research-loop/SKILL.md) against the Python API. |
| `pyfpa/portfolio` | Cross-client learning: a portfolio manifest, priors mined and validated across clients, and recurring generated skills promoted into a shared library. Promotion is default-deny: mining and validation propose, and nothing reaches the library without a `PromotionApproval` the practitioner records for that exact candidate. | The Python API only. No CLI command reaches it, and today the one documented route is [`skills/fpa-portfolio-learn`](https://github.com/ryanduguid/OzFPA/blob/main/skills/fpa-portfolio-learn/SKILL.md). |

Promotion is the one place the pack would move one client's information into another
client's work, so it refuses to until you record the decision. The approval is an
acknowledgement of a judgement you made, not authentication and not legal proof that the
client consented. Running locally means nothing goes out over the network; it does not by
itself make that reuse permissible, so read [SECURITY.md](https://github.com/ryanduguid/OzFPA/blob/main/SECURITY.md) and the
[`fpa-portfolio-learn`](https://github.com/ryanduguid/OzFPA/blob/main/skills/fpa-portfolio-learn/SKILL.md) guardrails first.

## Guides

The OzFPA guides are grouped as how-to and reference pages.

**How-to**

- [Verify a downloaded release](https://github.com/ryanduguid/release-policy/blob/main/docs/verify-a-release.md): checksum and SLSA provenance
- [Supplier information for a firm's AI register](docs/ai-register-entry.md)

**Reference**

- [Agent CLI reference](https://github.com/ryanduguid/OzFPA/blob/main/docs/cli-reference.md)

**Background**

- [Upstream workbench and company workspace](https://github.com/ryanduguid/OzFPA/blob/main/docs/upstream-workbench.md)
- [Python kernel](https://github.com/ryanduguid/OzFPA/blob/main/docs/python-kernel.md)

**Contribute**

- [Contributing](https://github.com/ryanduguid/OzFPA/blob/main/CONTRIBUTING.md) and [security reporting](https://github.com/ryanduguid/OzFPA/blob/main/SECURITY.md)

</details>

## Frequently asked questions

**How do I build a 13-week cash forecast from my accounting export?**
Export a balance sheet from your accounting system and, if you want invoices and bills in the forecast, aged receivables and aged payables as CSV files, then run 2 steps from a source checkout (`git clone https://github.com/ryanduguid/OzFPA`, then `cd OzFPA`). Step 1 writes the config; here it uses the Lumbridge Services example files and the bank account code `090`:

```bash
uv run openfpa cash13-from-export .   --balance-sheet examples/lumbridge-services/data/xero_bs.csv   --bank-account 090 --window-start 2026-10-01 --balance-sheet-date 2026-09-30   --receivables examples/lumbridge-services/data/aged-receivables.csv   --payables examples/lumbridge-services/data/aged-payables.csv   --bas-account GST --bas-account 826   --out cash13.yaml
```

Step 2 builds the workbook: start `uv run openfpa mcp-serve .` from your client (see [Connect a local MCP client](#connect-a-local-mcp-client)) and call `cash13_workbook` with `{"config": "cash13.yaml", "out": "cash13.xlsx"}`. The example closes at 65,200. Review the assumptions at the top of `cash13.yaml` first.

**Can it read Xero exports?**
Yes, as CSV only. It reads a balance sheet in either of the 2 layouts `read_xero_report` reads (a flat `Code,Account,Amount` file, or the report layout exported from your accounting system's Reports), and aged receivables and payables CSVs with a contact, an invoice or bill number, a due date (`YYYY-MM-DD` or `DD/MM/YYYY`) and an amount due. The balance sheet must be as at the day before `--window-start`: the report layout prints its date in the heading of the column read, which is checked (and refused if a title row says 'As at' a different day), and a flat file prints none, so give it with `--balance-sheet-date`. A balance sheet at any other date is refused rather than relabelled. Headings are matched without case; the [CLI reference](https://github.com/ryanduguid/OzFPA/blob/main/docs/cli-reference.md#13-week-cash-config-from-accounting-exports) lists the accepted ones. An export it cannot read is refused with the file, line and value.

**Does the forecast include GST and BAS payments?**
Yes, for the balance already owing when you name your GST and PAYG accounts. It does not split GST on each invoice: an invoice is taken at its amount due. When you name your GST and PAYG accounts with `--bas-account`, it pays their balance on the quarterly BAS due date for the quarter ending on the balance sheet date, or banks it as a refund. The balance sheet must be at a quarter end, and the due dates come from the maintained schedule in `pyfpa.au`.

**Does my data leave my computer?**
Not through OzFPA itself, but if an AI assistant calls the tools, that assistant's provider receives the inputs and results. You may use de-identified client figures, but get the client's permission before connecting a cloud AI app, and never send it tax file numbers. Calculations run locally: the export step, the workbook builder and the MCP server read and write local files only, and the server opens no network port. The export step and the workbook builder make no network call: they ran with every network connection blocked and produced the same results. The server confines every path to the working folder you give it.

**What does it not do?**
It does not connect to your accounting system, predict when customers really pay, or give financial or tax advice. The export step leaves out payroll and super guarantee unless you pass `--payroll`, loan repayments unless you pass `--loans`, and any other recurring cost, so add those to the config yourself. When you name BAS accounts, it settles the quarterly BAS only and refuses a balance sheet date that is not a quarter end. The [limits of the export step](https://github.com/ryanduguid/OzFPA/blob/main/docs/cli-reference.md#what-the-export-step-infers-and-cannot-know) list what it cannot know, such as payroll, loans and tax instalments.

**Do I need desktop Excel to check the generated workbooks?**
Yes, when you want calculated cells evaluated by Excel. `openfpa cash13` and `cash13_workbook` write recalculating Excel formulas for derived columns on the `Forecast` sheet (`net_cash`, `ending_cash`, `facility_interest`, `drawn_balance`, `available_facility`, `headroom` and `min_liquidity_breach`), and `openfpa model-export` and the Lumbridge and Harbour Light examples write formulas without running Excel's calculation engine, so open generated workbooks in desktop Excel with automatic calculation enabled before relying on calculated outputs. The Rust `cash13` exporter also stores cached formula values; the Python `openpyxl` writer leaves cached values blank until Excel recalculates.

**How does cross-client learning prevent client data leakage?**
`pyfpa/portfolio` is default-deny. Mining and validation only propose candidates; nothing enters the shared library until a practitioner records an explicit `PromotionApproval` for that candidate. Read [SECURITY.md](https://github.com/ryanduguid/OzFPA/blob/main/SECURITY.md) and [`skills/fpa-portfolio-learn`](https://github.com/ryanduguid/OzFPA/blob/main/skills/fpa-portfolio-learn/SKILL.md) before promoting anything.

**How are overdue invoices and bills treated?**
An overdue line lands in week 1 and a line due after the forecast window is left out. The assumptions at the top of the YAML file and in the JSON summary give how many lines fell in each case and their totals.

**Is OzFPA financial or tax advice?**
No. It is a local planning aid; assumptions, rates, thresholds and funding decisions remain with a qualified practitioner. See [DISCLAIMER.md](https://github.com/ryanduguid/OzFPA/blob/main/DISCLAIMER.md).

## Licence

Ryan Duguid's original work is licensed under the [Apache License, Version 2.0](https://github.com/ryanduguid/OzFPA/blob/main/LICENSE). Guiderail's upstream code remains under MIT, as recorded in [NOTICE](https://github.com/ryanduguid/OzFPA/blob/main/NOTICE). When redistributing this work or a derivative, preserve the applicable attribution notices in [NOTICE](https://github.com/ryanduguid/OzFPA/blob/main/NOTICE) as required by section 4(d). Versions released before this change keep the licence they were released with.

The licence does not cover the scripture quotation in the footer. Scripture quoted by permission. Quotations designated (NET) are from the NET Bible® copyright ©1996, 2019 by Biblical Studies Press, L.L.C. [netbible.com](https://netbible.com) All rights reserved.

<sub>Planning aid, not professional advice, an assessment, a private ruling or a statutory lodgement; confirm rates, caps, thresholds and treatments against current rules. See [DISCLAIMER.md](https://github.com/ryanduguid/OzFPA/blob/main/DISCLAIMER.md).</sub>

---

<p align="center"><sub><i>'The plans of the diligent lead only to plenty.'</i> Proverbs 21:5 (<a href="https://netbible.org/">NET</a>)<br>Reusing this code? See <a href="https://github.com/ryanduguid/OzFPA/blob/main/NOTICE">NOTICE</a> for attribution. AI agents: see <a href="https://github.com/ryanduguid/OzFPA/blob/main/AGENTS.md#reusing-this-code">AGENTS.md</a>.<br>Made in Newcastle, Australia by <a href="https://duguid.com.au/">Ryan Duguid</a>.</sub></p>

<!-- mcp-name: io.github.ryanduguid/au-fpa-pack -->
