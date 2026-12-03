# Rust coverage

The `au-fpa-pack` crate runs weekly cash forecasts, scenario comparisons and delay simulations
without Python. The existing `pyfpa` imports and `openfpa` commands remain
available to skills, workbook users and Python callers. The crate has its own
command name so the 2 installations can share a directory.

| Python source | Rust result |
| --- | --- |
| `pyfpa/cash13/schemas.py` and `flows.py` | Checked inputs and the dates or weeks on which each flow falls |
| `forecast.py` | Base weekly receipts, disbursements, net cash, closing balance and any headroom |
| `runway.py` and `scenarios.py` | Ordered comparison rows, including the base case and every breach week |
| `bands.py` | Seeded delays, counts below zero and the buffer, and the weekly paths of the first runs at each ranked minimum |

The delay simulation uses the same integer seed and draw order as Python.
Each run visits the first day and dates on which money could move. It keeps
one minimum per run and replays the stream to recover the selected paths.
Only those paths need the full calendar. The simulation works in whole cents.

The comparison uses current source rules, including the limit of 3 alternatives,
case-insensitive scenario names, opening overrides and extra weekly amounts.
The published Python 0.9.0 predates these rules. Compare the shared inputs
against that wheel as well.

Run `scripts/check_cash13.py` with the release executable as its argument.
For the wheel check, use a separate Python 3.14 environment containing
`au-fpa-pack==0.9.0`. From outside the checkout, pass the absolute paths to
the script and executable and add `--shared-only`. Check that `pyfpa.__file__`
points into that environment. CI runs the full set against the checkout.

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
