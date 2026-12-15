//! Companion connector files carried by the Python and Rust scaffolds.

use crate::{python_text::quote, workspace_connectors::ConnectorManifest};

const PREFIX: &str = r###"from __future__ import annotations

import csv
from math import isfinite
from pathlib import Path


"###;
const SUFFIX: &str = r###"

def _parse_amount(raw: str | None) -> float:
    if raw is None:
        raise ValueError("missing amount field")
    value = raw.strip().replace("$", "").replace(",", "")
    if value in ("", "-"):
        return 0.0
    negative = value.startswith("(") and value.endswith(")")
    if negative:
        value = value[1:-1]
    amount = float(value)
    if not isfinite(amount):
        raise ValueError("amount must be finite")
    return -amount if negative else amount


def normalize_fixture(path: str | Path) -> dict[str, float]:
    path = Path(path)
    result: dict[str, float] = {}
    with path.open(encoding="utf-8-sig", newline="") as handle:
        reader = csv.DictReader(handle)
        fields = reader.fieldnames or []
        required = {SOURCE_ACCOUNT_COLUMN, SOURCE_AMOUNT_COLUMN}
        if not required.issubset(fields):
            raise ValueError(
                f"expected columns {sorted(required)}, got {fields}"
            )
        if any(not name.strip() for name in fields):
            raise ValueError("unnamed source CSV columns")
        if len(fields) != len(set(fields)):
            raise ValueError("duplicate source CSV columns")
        for row in reader:
            if None in row:
                raise ValueError(f"extra fields in source CSV row {reader.line_num}")
            account = (row.get(SOURCE_ACCOUNT_COLUMN) or "").strip()
            if not account:
                if any((value or "").strip() for value in row.values()):
                    raise ValueError(f"missing account in source CSV row {reader.line_num}")
                continue
            if account in result:
                raise ValueError(f"duplicate account: {account}")
            result[account] = _parse_amount(row.get(SOURCE_AMOUNT_COLUMN))
    return result


def extract_live() -> dict[str, float]:
    raise NotImplementedError(
        "Implement host-authenticated live extraction before invoking live mode"
    )


def write_normalized(values: dict[str, float], path: str | Path) -> None:
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="") as handle:
        writer = csv.writer(handle)
        writer.writerow(["Account", "Amount"])
        writer.writerows(sorted(values.items()))
"###;

pub(crate) fn module(account: &str, amount: &str) -> String {
    format!(
        "{PREFIX}SOURCE_ACCOUNT_COLUMN = {}\nSOURCE_AMOUNT_COLUMN = {}\n{SUFFIX}",
        quote(account),
        quote(amount),
    )
}

pub(crate) const RUNNER: &str = r###"from __future__ import annotations

import argparse

from connector import extract_live, normalize_fixture, write_normalized


def main() -> None:
    parser = argparse.ArgumentParser()
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--fixture")
    mode.add_argument("--live", action="store_true")
    parser.add_argument("--output", required=True)
    args = parser.parse_args()

    values = extract_live() if args.live else normalize_fixture(args.fixture)
    write_normalized(values, args.output)


if __name__ == "__main__":
    main()
"###;

pub(crate) fn readme(manifest: &ConnectorManifest) -> String {
    format!(
        r#"# {name}

{description}

## Contract

- Source ID: `{source}`
- Authentication: `{auth}`
- Fixture: `{fixture}`
- Fixture adapter: built-in `{adapter}` parser
- Duplicate accounts: fail
- Unmapped accounts: fail
- Golden mapped totals: stored in `connector.yaml`

## Validate

```bash
openfpa connector-validate . --name {name}
```

Fixture validation never accesses a live system. Implement `extract_live()` in
`connector.py` and add a fixture-backed test for the source response shape.
Keep live extraction outside `connector.yaml` and invoke it only through an
explicit, host-controlled workflow.

Never commit credentials or an unredacted production export.
"#,
        name = manifest.name,
        description = manifest.description,
        source = manifest.source_id,
        auth = manifest.auth_method,
        fixture = manifest.fixture_path,
        adapter = manifest.fixture_adapter,
    )
}
