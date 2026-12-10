from __future__ import annotations

import csv
from math import isfinite
from pathlib import Path


def _posting(raw: str | None) -> tuple[float, str, bool]:
    """Keep the validated decimal text for controls that need the original amount."""
    if raw is None:
        raise ValueError("missing amount field")
    s = raw.strip().replace("$", "").replace(",", "")
    if s in ("", "-"):
        return 0.0, "0", False
    negative = s.startswith("(") and s.endswith(")")
    if negative:
        s = s[1:-1]
    value = float(s)
    if not isfinite(value):
        raise ValueError("amount must be finite")
    return (-value if negative else value), s, negative


def _parse_amount(raw: str | None) -> float:
    return _posting(raw)[0]


def read_pl_csv(path: str | Path) -> dict[str, float]:
    """Parse a 2-column (Account, Amount) P&L export into {account: amount}."""
    p = Path(path)
    if not p.exists():
        raise FileNotFoundError(f"P&L CSV not found: {p}")
    result: dict[str, float] = {}
    with p.open(encoding="utf-8-sig", newline="") as f:
        reader = csv.DictReader(f)
        fields = reader.fieldnames or []
        if "Account" not in fields or "Amount" not in fields:
            raise ValueError(
                f"expected columns 'Account' and 'Amount', got {fields}"
            )
        if any(not name.strip() for name in fields):
            raise ValueError("unnamed P&L CSV columns")
        if len(fields) != len(set(fields)):
            raise ValueError("duplicate P&L CSV columns")
        for row in reader:
            if None in row:
                raise ValueError(f"extra fields in P&L CSV row {reader.line_num}")
            account = (row["Account"] or "").strip()
            if not account:
                if any((value or "").strip() for value in row.values()):
                    raise ValueError(f"missing account in P&L CSV row {reader.line_num}")
                continue
            if account in result:
                raise ValueError(f"duplicate account in P&L CSV: {account!r}")
            result[account] = _parse_amount(row["Amount"])
    return result
