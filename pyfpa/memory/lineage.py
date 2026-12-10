from __future__ import annotations

import csv
import math
import re
from collections import Counter, defaultdict
from collections.abc import Iterator
from decimal import Decimal
from fractions import Fraction
from pathlib import Path
from typing import Any, Literal

import pandas as pd
from pydantic import BaseModel, Field, field_validator, model_validator

from pyfpa.io.loaders import read_optional_yaml, write_yaml
from pyfpa.io.pl_csv import _posting


def required_text(value: str) -> str:
    """Strip a text field and reject an empty result."""
    value = value.strip()
    if not value:
        raise ValueError("value must not be empty")
    return value

SourceKind = Literal[
    "local_file",
    "shared_folder",
    "accounting_system",
    "operating_system",
    "api",
    "public_filing",
    "manual",
]
MappingStatus = Literal["mapped", "ignored"]


class SourceRecord(BaseModel):
    source_id: str = Field(pattern=r"^[a-z][a-z0-9-]*$")
    kind: SourceKind
    location: str
    entity: str
    currency: str = Field(min_length=3, max_length=3)
    periods: list[str] = Field(default_factory=list)
    extraction_method: str
    refreshed_at: str = ""
    notes: str = ""

    @field_validator("location", "entity", "extraction_method")
    @classmethod
    def validate_required_text(cls, value: str) -> str:
        return required_text(value)

    @field_validator("currency")
    @classmethod
    def normalize_currency(cls, value: str) -> str:
        currency = value.upper()
        if len(currency) != 3:
            raise ValueError("currency must contain exactly 3 characters after uppercasing")
        return currency

    @field_validator("periods")
    @classmethod
    def normalize_periods(cls, value: list[str]) -> list[str]:
        periods = [item.strip() for item in value]
        if any(not item for item in periods):
            raise ValueError("periods must not contain empty values")
        return list(dict.fromkeys(periods))


class SourceRegistry(BaseModel):
    schema_version: int = 1
    sources: list[SourceRecord] = Field(default_factory=list)

    @model_validator(mode="after")
    def validate_unique_source_ids(self) -> SourceRegistry:
        source_ids = [source.source_id for source in self.sources]
        duplicates = sorted(
            source_id
            for source_id, count in Counter(source_ids).items()
            if count > 1
        )
        if duplicates:
            raise ValueError(f"duplicate source IDs: {duplicates}")
        return self


class MappingRule(BaseModel):
    source_id: str = Field(pattern=r"^[a-z][a-z0-9-]*$")
    source_value: str
    target: str
    status: MappingStatus = "mapped"
    rationale: str = ""

    @field_validator("source_value", "target", "rationale")
    @classmethod
    def normalize_text(cls, value: str) -> str:
        return value.strip()

    @model_validator(mode="after")
    def validate_rule(self) -> MappingRule:
        if not self.source_value:
            raise ValueError("source_value must not be empty")
        if self.status == "mapped" and not self.target:
            raise ValueError("mapped rules require a target")
        if self.status == "ignored" and not self.rationale:
            raise ValueError("ignored rules require a rationale")
        return self


class MappingRegistry(BaseModel):
    schema_version: int = 1
    mappings: list[MappingRule] = Field(default_factory=list)

    @model_validator(mode="after")
    def validate_unique_mapping_keys(self) -> MappingRegistry:
        keys = [
            (mapping.source_id, mapping.source_value)
            for mapping in self.mappings
        ]
        duplicates = sorted(
            f"{source_id}:{source_value}"
            for (source_id, source_value), count in Counter(keys).items()
            if count > 1
        )
        if duplicates:
            raise ValueError(f"duplicate mapping keys: {duplicates}")
        return self


def load_source_registry(path: str | Path) -> SourceRegistry:
    data = read_optional_yaml(path)
    return SourceRegistry.model_validate({} if data is None else data)


def save_source_registry(registry: SourceRegistry, path: str | Path) -> None:
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    write_yaml(path, registry.model_dump())


def register_source(
    registry: SourceRegistry,
    source: SourceRecord,
    *,
    overwrite: bool = False,
) -> SourceRegistry:
    retained = [item for item in registry.sources if item.source_id != source.source_id]
    if len(retained) < len(registry.sources) and not overwrite:
        raise ValueError(f"source already registered: {source.source_id}")
    return registry.model_copy(update={
        "sources": sorted([*retained, source], key=lambda item: item.source_id)
    })


def load_mapping_registry(path: str | Path) -> MappingRegistry:
    data = read_optional_yaml(path)
    return MappingRegistry.model_validate({} if data is None else data)


def save_mapping_registry(registry: MappingRegistry, path: str | Path) -> None:
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    write_yaml(path, registry.model_dump())


def register_mapping(
    registry: MappingRegistry,
    mapping: MappingRule,
    *,
    overwrite: bool = False,
) -> MappingRegistry:
    key = (mapping.source_id, mapping.source_value)
    retained = [
        item for item in registry.mappings
        if (item.source_id, item.source_value) != key
    ]
    if len(retained) < len(registry.mappings) and not overwrite:
        raise ValueError(
            f"mapping already registered: {mapping.source_id}:{mapping.source_value}"
        )
    return registry.model_copy(update={
        "mappings": sorted(
            [*retained, mapping],
            key=lambda item: (item.source_id, item.source_value),
        )
    })


def profile_table(path: str | Path) -> dict[str, Any]:
    path = Path(path)
    if not path.exists():
        raise FileNotFoundError(f"source file not found: {path}")
    suffix = path.suffix.casefold()
    if suffix == ".csv":
        frame = pd.read_csv(path)
    elif suffix == ".tsv":
        frame = pd.read_csv(path, sep="\t")
    elif suffix in {".xls", ".xlsm", ".xlsx"}:
        frame = pd.read_excel(path)
    else:
        raise ValueError("source-profile supports CSV, TSV, XLS, XLSM, and XLSX")
    return {
        "path": str(path),
        "rows": len(frame),
        "columns": [str(column) for column in frame.columns],
        "empty_by_column": {
            str(column): int(frame[column].isna().sum())
            for column in frame.columns
        },
        "duplicate_rows": int(frame.duplicated().sum()),
    }


def _finite_reconciliation_value(value: float, name: str) -> float:
    if not math.isfinite(value):
        raise ValueError(f"{name} must be finite")
    return value


def _validate_reconciliation_tolerances(tolerance: float, abs_tolerance: float) -> None:
    for name, value in (("tolerance", tolerance), ("abs_tolerance", abs_tolerance)):
        _finite_reconciliation_value(value, name)
        if value < 0:
            raise ValueError(f"{name} must be non-negative")


def _account_rows(
    path: Path, account_column: str, columns: tuple[str, ...],
) -> Iterator[tuple[int, str, dict[str, str]]]:
    """Yield each source CSV row that names an account, refusing a malformed table.

    A wholly blank row is skipped; a row with values but no account is refused.
    """
    if path.suffix.casefold() != ".csv":
        raise ValueError("reconcile-source currently supports CSV files")
    with path.open(encoding="utf-8-sig", newline="") as handle:
        reader = csv.DictReader(handle)
        fields = reader.fieldnames or []
        required = (account_column, *columns)
        if any(column not in fields for column in required):
            names = " and ".join(repr(column) for column in required)
            raise ValueError(f"expected columns {names}, got {fields}")
        if any(not name.strip() for name in fields):
            raise ValueError("unnamed source CSV columns")
        if len(fields) != len(set(fields)):
            raise ValueError("duplicate source CSV columns")
        for row in reader:
            if None in row:
                raise ValueError(f"extra fields in source CSV row {reader.line_num}")
            account = (row.get(account_column) or "").strip()
            if not account:
                if any((value or "").strip() for value in row.values()):
                    raise ValueError(f"missing account in source CSV row {reader.line_num}")
                continue
            yield reader.line_num, account, row


_MONTH = re.compile(r"[0-9]{4}-(?:0[1-9]|1[0-2])")


def _ledger_amount(raw: str | None) -> Fraction:
    value, text, negative = _posting(raw)
    # Preserve small postings whilst bounding expansion of short exponents
    # that already round the input to binary zero.
    if not value:
        digits, _, exponent = text.lower().partition("e")
        if not Decimal(digits):
            return Fraction()
        if exponent and Decimal(exponent) < -1024:
            raise ValueError("control amount out of range")
    amount = Fraction(Decimal(text))
    return -amount if negative else amount


def _reported(amount: Fraction, label: str) -> float:
    try:
        return float(amount)
    except OverflowError as exc:
        raise ValueError(f"{label} must be finite") from exc


def _add(total: Fraction, amount: Fraction, label: str) -> Fraction:
    result = total + amount
    # Retain the refusal of intermediate overflow even on cancellation.
    _reported(result, label)
    return result


def _flat_rows(
    path: Path, account_column: str, period_column: str, amount_column: str,
) -> list[tuple[str, str, Fraction]]:
    rows: list[tuple[str, str, Fraction]] = []
    for line, account, row in _account_rows(path, account_column, (period_column, amount_column)):
        period = (row.get(period_column) or "").strip()
        if not _MONTH.fullmatch(period):
            raise ValueError(f"period in source CSV row {line} must be a month written YYYY-MM, got {period!r}")
        rows.append((account, period, _ledger_amount(row.get(amount_column))))
    if not rows:
        raise ValueError("source CSV has no account rows")
    return rows


def flat_actuals_table(
    path: str | Path,
    *,
    source_id: str,
    mappings: MappingRegistry,
    account_column: str = "account_id",
    period_column: str = "period",
    amount_column: str = "amount",
) -> dict[str, Any]:
    """Map an unpivoted actuals table, one row per account and month, to targets.

    Each row holds an account id, a month written YYYY-MM and an amount, so one
    file can carry income statement flows or balance sheet balances for any
    number of months. It is read with the same refusals as
    reconcile_account_table and mapped through the same exact rules.

    The table fails on a repeated account and month, an account with no rule,
    or a month missing between its first and last month. Ignored accounts are
    listed and left out. ``actuals`` gives each target's total for every month
    in order, zero where none of its accounts has a row that month.
    """
    path = Path(path)
    rows = _flat_rows(path, account_column, period_column, amount_column)

    keys = Counter((account, period) for account, period, _ in rows)
    duplicates = sorted(f"{account} {period}" for (account, period), count in keys.items() if count > 1)
    rules = {item.source_value: item for item in mappings.mappings if item.source_id == source_id}
    accounts = sorted({account for account, _, _ in rows})
    unmapped = [account for account in accounts if account not in rules]
    ignored = [account for account in accounts if account in rules and rules[account].status == "ignored"]
    seen = {period for _, period, _ in rows}
    months = [str(month) for month in pd.period_range(min(seen), max(seen), freq="M")]
    missing_periods = [month for month in months if month not in seen]

    targets = sorted({
        rules[account].target for account in accounts
        if account in rules and rules[account].status == "mapped"
    })
    amounts: dict[tuple[str, str], Fraction] = defaultdict(Fraction)
    for account, period, amount in rows:
        rule = rules.get(account)
        if rule is not None and rule.status == "mapped":
            key = (rule.target, period)
            amounts[key] = _add(amounts[key], amount, f"{period} total for {rule.target!r}")
    actuals = {target: dict.fromkeys(months, 0.0) for target in targets}
    for (target, period), total in amounts.items():
        actuals[target][period] = float(total)
    return {
        "source_id": source_id,
        "path": str(path),
        "row_count": len(rows),
        "periods": months,
        "duplicates": duplicates,
        "unmapped": unmapped,
        "ignored": ignored,
        "missing_periods": missing_periods,
        "actuals": actuals,
        "passed": not duplicates and not unmapped and not missing_periods,
    }


def reconcile_account_table(
    path: str | Path,
    *,
    source_id: str,
    mappings: MappingRegistry,
    account_column: str,
    amount_column: str,
    expected: dict[str, float] | None = None,
    tolerance: float = 0.0,
    abs_tolerance: float = 0.005,
) -> dict[str, Any]:
    """Check mapping coverage and optional totals.

    Sum the original postings for each target before rounding to a float.
    Sum the unrounded target amounts for the combined mapped total.

    Variance compares the original decimal postings against the decimal spelling
    of the supplied control. Reported balances remain floats, so subtracting the
    displayed balances can lose a difference that the control retains.
    A target agrees when its variance is within abs_tolerance, in currency units
    (half a cent by default, so float noise passes and a one-cent gap does not),
    or within tolerance, a relative fraction that is off unless set. A relative
    default hid cross-mapped amounts: 3,000 moved between two revenue targets
    passed at 1%. Whole-dollar controls need abs_tolerance=0.5.

    Without expected totals, passed reports mapping coverage only. The CLI
    requires expected_provided before reporting successful reconciliation.
    Controls, tolerances and calculated evidence must be finite; tolerances
    must also be non-negative. Unrepresentable arithmetic is refused.
    """
    _validate_reconciliation_tolerances(tolerance, abs_tolerance)
    expected = {
        target: _finite_reconciliation_value(float(amount), f"expected total for {target!r}")
        for target, amount in (expected or {}).items()
    }
    path = Path(path)
    rules = {
        item.source_value: item
        for item in mappings.mappings
        if item.source_id == source_id
    }
    postings: dict[str, Fraction] = defaultdict(Fraction)
    source = Fraction()
    rows = [
        (account, _ledger_amount(row.get(amount_column)))
        for _, account, row in _account_rows(path, account_column, (amount_column,))
    ]
    accounts = [account for account, _ in rows]
    for account, amount in rows:
        source = _add(source, amount, "source total")
        rule = rules.get(account)
        if rule is not None and rule.status == "mapped":
            target = rule.target
            postings[target] = _add(postings[target], amount, f"mapped total for {target!r}")

    source_total = float(source)
    duplicates = sorted(
        account for account, count in Counter(accounts).items() if count > 1
    )
    unmapped = sorted({
        account for account in accounts if account not in rules
    })
    ignored = sorted({
        account for account in accounts
        if account in rules and rules[account].status == "ignored"
    })
    combined = Fraction()
    for total in postings.values():
        combined = _add(combined, total, "mapped total")
    mapped_total = float(combined)
    mapped_totals = {target: float(total) for target, total in postings.items()}

    variances: dict[str, dict[str, float | bool | None]] = {}
    absolute = Fraction(str(float(abs_tolerance)))
    relative = Fraction(str(float(tolerance)))
    for target in sorted(set(mapped_totals) | set(expected)):
        mapped = mapped_totals.get(target)
        expected_value = expected.get(target)
        variance = variance_pct = None
        within = False
        if mapped is not None and expected_value is not None:
            reference = Fraction(str(expected_value))
            gap = postings[target] - reference
            within = abs(gap) <= max(absolute, relative * abs(reference))
            variance = _reported(gap, f"variance for {target!r}")
            if reference:
                variance_pct = _reported(gap / abs(reference), f"relative variance for {target!r}")
        variances[target] = {
            "mapped": mapped,
            "expected": expected_value,
            "variance": variance,
            "variance_pct": variance_pct,
            "within_tolerance": within,
        }

    expected_passed = all(
        item["within_tolerance"] for item in variances.values()
    ) if expected else True
    passed = not duplicates and not unmapped and expected_passed
    return {
        "source_id": source_id,
        "path": str(path),
        "row_count": len(accounts),
        "source_total": source_total,
        "mapped_total": mapped_total,
        "mapped_totals": mapped_totals,
        "duplicates": duplicates,
        "unmapped": unmapped,
        "ignored": ignored,
        "expected_provided": bool(expected),
        "variances": variances,
        "passed": passed,
    }
