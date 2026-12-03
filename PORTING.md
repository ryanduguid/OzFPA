# Rust coverage

The `au-fpa-pack` crate runs weekly projections, comparisons, delay simulations,
collections and shortfall checks
without Python. The existing `pyfpa` imports and `openfpa` commands remain
available to skills, workbook users and Python callers. The crate has its own
command name so the 2 installations can share a directory.

| Python source | Rust result |
| --- | --- |
| `pyfpa/cash13/schemas.py` and `flows.py` | Checked inputs and the dates or weeks on which each flow falls |
| `forecast.py` | Base weekly receipts, disbursements, net cash, closing balance and any headroom |
| `runway.py` and `scenarios.py` | Ordered comparison rows, including the base case and every breach week |
| `bands.py` | Seeded delays, counts below zero and the buffer, and the weekly paths of the first runs at each ranked minimum |
| `levers.py` | Debtor lateness and the effect of moving one debtor’s receipts at a time |
| `actions.py` | Up to 3 actions per risk week, matched to the flows already in the forecast |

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

The comparison uses current source rules, including the limit of 3 alternatives,
case-insensitive scenario names, opening overrides and extra weekly amounts.
The published Python 0.9.0 predates these rules. Compare the shared inputs
against that wheel as well.

Run `uv run --locked --extra dev cargo test --locked --release --test python_tables checkout -- --ignored`.
Rust generates the cases and sends them to Python in one batch for the
reference tables. The Rust test runs the command in an empty directory for
each case and checks the output and files.

For the wheel comparison, activate a separate Python 3.14 environment containing
`au-fpa-pack==0.9.0`. Check that `python -I -c "import pyfpa; print(pyfpa.__file__)"`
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

The Rust command reads typed YAML with ISO calendar dates and whole week
numbers. It emits one JSON document. Compare the bytes after serialising both
sets of records with the same JSON encoder, since pandas returns tables and
JSON permits several spellings of a number. Reject bad inputs before writing
any output. File arguments, diagnostics and the JSON envelope belong to the
new command. It creates no workbook or company files.

Workbook generation, connectors, company memory and workflows that import
`pyfpa` still use the Python package. Keep the Python reference available for
the skills and for comparison whenever either implementation changes.
