# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Static structure checks for model workbooks.

``verify_workbook`` proves the numbers agree with the engine.
``verify_structure`` proves the build standard without recalculating
anything: every editable driver is a named input on the Assumptions sheet
and styled as one, the Model sheet carries formulas only in its calculation
cells, the formula vocabulary stays restricted, each month column carries
one period label, and a ``check_*`` row holds the workbook's own ties.
"""

from __future__ import annotations

import re
import zlib
from collections.abc import Iterator
from pathlib import Path
from zipfile import BadZipFile, LargeZipFile

from openpyxl import load_workbook
from openpyxl.cell.cell import Cell, MergedCell
from openpyxl.utils import column_index_from_string
from openpyxl.utils.exceptions import InvalidFileException
from openpyxl.workbook.workbook import Workbook
from openpyxl.worksheet.formula import ArrayFormula, DataTableFormula
from openpyxl.worksheet.worksheet import Worksheet
from pydantic import BaseModel

from pyfpa.excel.toolkit import INPUT_FONT_COLOR
from pyfpa.excel.verify import _TOKEN

_ALLOWED_FUNCTIONS = frozenset({"SUM", "MIN", "MAX", "IF"})
_BUILTIN_SHEET_NAMES = frozenset({
    "_xlnm.print_area",
    "_xlnm.print_titles",
    "_xlnm._filterdatabase",
    "_xlnm.criteria",
    "_xlnm.database",
    "_xlnm.extract",
    "_xlnm.consolidate_area",
    "_xlnm.sheet_title",
})
_CELL_REF = re.compile(r"\$?([A-Za-z]{1,3})\$?([0-9]{1,7})")
_ROW_RANGE = re.compile(r"\$?([0-9]{1,7})\s*:\s*\$?([0-9]{1,7})")
_ADDRESS = r"\$?[A-Za-z]{1,3}\$?[0-9]{1,7}"
_AREA = rf"(?:'(?:[^']|'')*'|[^'!,\s]+)!{_ADDRESS}(?::{_ADDRESS})?"
_INPUT_AREAS = re.compile(rf"{_AREA}(?:\s*,\s*{_AREA})*")
_REQUIRED_SHEETS = ("Assumptions", "Model")


class StructureReport(BaseModel):
    passed: bool
    failures: list[str]
    checks_run: int


def _font_rgb(cell: object) -> str:
    color = cell.font.color  # type: ignore[attr-defined]
    if color is None:
        return ""
    return str(color.rgb or "").upper()


def _is_input_styled(cell: object) -> bool:
    return _font_rgb(cell).endswith(INPUT_FONT_COLOR)


def _stored_cells(ws: Worksheet) -> Iterator[Cell | MergedCell]:
    """Visit loaded cells in row order without creating blanks up to a distant style."""
    # Normal-mode openpyxl iter_rows() allocates the entire rectangle, even for values_only.
    for coordinate in sorted(ws._cells):
        yield ws._cells[coordinate]


def _content_bounds(ws: Worksheet) -> tuple[int, int]:
    """Last row and column carrying a value; formatting-only cells do not count."""
    last_row = 0
    last_col = 0
    for cell in _stored_cells(ws):
        if cell.value is not None:
            last_row = max(last_row, cell.row)
            last_col = max(last_col, cell.column)
    return last_row, last_col


def _formula_parts(formula: str, check_rows: set[int]) -> tuple[list[str], bool]:
    """Use whole Excel tokens so quoted text, exponents and names cannot count as ties."""
    functions = []
    outside = other_sheet = False
    range_start: int | None = None
    for match in _TOKEN.finditer(formula):
        token = match.group()
        if token.startswith("#") or formula[:match.start()].endswith("#"):
            other_sheet = False
            range_start = None
            continue
        if token.endswith("!") or formula.startswith("!", match.end()):
            other_sheet = token.removesuffix("!").strip("'").lower() != "model"
            continue
        after = formula[match.end():].lstrip()
        start, range_start = range_start, None
        if (token[0].isalpha() or token[0] in "_\\") and after.startswith("("):
            functions.append(token)
        elif not outside:
            if rows := _ROW_RANGE.fullmatch(token):
                first, last = int(rows[1]), int(rows[2])
            elif (ref := _CELL_REF.fullmatch(token)) and column_index_from_string(ref[1]) <= 16384:
                last = int(ref[2])
                first = last if start is None else start
                if after.startswith(":"):
                    range_start = last
            else:
                other_sheet = False
                continue
            low, high = sorted((first, last))
            outside = 1 <= low and high <= 1048576 and (
                other_sheet or any(row not in check_rows for row in range(low, high + 1))
            )
        other_sheet = False
    return functions, outside


def _check_named_target(
    assumptions: Worksheet,
    name: str,
    sheet: str,
    ref: str,
    covered: set[tuple[int, int]],
) -> tuple[list[str], int]:
    failures: list[str] = []
    checks = 0
    targets = assumptions[ref.replace("$", "")]
    if not isinstance(targets, tuple):
        targets = ((targets,),)
    shown = f"{sheet}!{ref}"
    for row_cells in targets:
        for cell in row_cells:
            checks += 1
            covered.add((cell.row, cell.column))
            value = cell.value
            if cell.data_type == "f":
                failures.append(
                    f"input {name} ({shown}): contains a formula; drivers hold values"
                )
            elif isinstance(value, bool) or not isinstance(value, (int, float)):
                failures.append(f"input {name} ({shown}): is not a number")
            elif not _is_input_styled(cell):
                failures.append(
                    f"input {name} ({shown}): is not styled as an input "
                    f"(font colour {INPUT_FONT_COLOR})"
                )
    return failures, checks


def _named_input_failures(wb: Workbook, checks: int) -> tuple[list[str], int]:
    """Every defined name is an editable driver, and every driver is covered by one."""
    failures: list[str] = []
    assumptions = wb["Assumptions"]
    covered: set[tuple[int, int]] = set()
    for name in wb.defined_names:
        checks += 1
        defined = wb.defined_names[name]
        # Openpyxl also extracts range operands from calculations.
        if not _INPUT_AREAS.fullmatch(defined.attr_text or ""):
            failures.append(f"input {name}: expected a cell or range on the Assumptions sheet")
            continue
        destinations = [(str(sheet).strip("'"), ref) for sheet, ref in defined.destinations]
        if any(sheet != "Assumptions" for sheet, _ in destinations):
            failures.append(
                f"input {name}: drivers must live on the Assumptions sheet, "
                f"found {destinations}"
            )
            continue
        for sheet, ref in destinations:
            target_failures, target_checks = _check_named_target(
                assumptions, name, sheet, ref, covered
            )
            failures.extend(target_failures)
            checks += target_checks
    for cell in _stored_cells(assumptions):
        value = cell.value
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            continue
        checks += 1
        if (cell.row, cell.column) not in covered:
            failures.append(
                f"Assumptions!{cell.coordinate}: numeric driver is not covered by a named input"
            )
    return failures, checks


def _sheet_defined_name_failures(wb: Workbook, checks: int) -> tuple[list[str], int]:
    """Reject non-builtin sheet-scoped defined names that shadow or bypass drivers."""
    failures: list[str] = []
    global_names = {name.lower() for name in wb.defined_names}
    for ws in wb.worksheets:
        checks += 1
        for name in ws.defined_names:
            if name.lower() in _BUILTIN_SHEET_NAMES:
                continue
            if name.lower() in global_names:
                failures.append(
                    f"{ws.title}: sheet-scoped defined name {name!r} shadows "
                    f"a workbook-scoped defined name"
                )
            else:
                failures.append(
                    f"{ws.title}: sheet-scoped defined name {name!r} is not allowed; "
                    f"drivers must be workbook-scoped on the Assumptions sheet"
                )
    return failures, checks


def _data_table_failures(wb: Workbook, checks: int) -> tuple[list[str], int]:
    """Reject what-if Data Table cells across all worksheets."""
    failures: list[str] = []
    for ws in wb.worksheets:
        checks += 1
        for cell in _stored_cells(ws):
            if isinstance(cell.value, DataTableFormula):
                failures.append(
                    f"{ws.title}!{cell.coordinate}: what-if Data Table formula is not allowed"
                )
    return failures, checks


def verify_structure(path: str | Path) -> StructureReport:
    """Check a model workbook's layout contract. No formulas are evaluated."""
    workbook_path = Path(path)
    try:
        wb = load_workbook(workbook_path)
    except (
        OSError,
        EOFError,
        BadZipFile,
        LargeZipFile,
        zlib.error,
        SyntaxError,
        InvalidFileException,
        IndexError,
        KeyError,
        TypeError,
        ValueError,
    ) as exc:
        return StructureReport(
            passed=False,
            failures=[f"workbook could not be loaded: {type(exc).__name__}: {exc}"],
            checks_run=1,
        )
    failures: list[str] = []
    checks = 0

    for sheet in _REQUIRED_SHEETS:
        checks += 1
        if sheet not in wb.sheetnames:
            failures.append(f"{sheet} sheet is missing")
    if failures:
        return StructureReport(passed=False, failures=failures, checks_run=checks)

    model = wb["Model"]
    last_row, last_col = _content_bounds(model)

    # Period header: one label per month column, no gaps or duplicates.
    checks += 1
    headers = [model.cell(row=1, column=c).value for c in range(2, last_col + 1)]
    if not headers:
        failures.append("Model sheet has no month columns")
    seen: set[str] = set()
    for m_idx, label in enumerate(headers, start=1):
        text = "" if label is None else str(label).strip()
        if not text:
            failures.append(f"Model header month {m_idx}: empty period label")
        elif text in seen:
            failures.append(f"Model header month {m_idx}: duplicate period label {text!r}")
        else:
            seen.add(text)

    check_rows = {
        row
        for row in range(2, last_row + 1)
        if str(model.cell(row=row, column=1).value or "").strip().startswith("check_")
    }

    # Model rows: labelled, formulas only, restricted vocabulary, no input colour.
    for row in range(2, last_row + 1):
        label = model.cell(row=row, column=1).value
        text = "" if label is None else str(label).strip()
        checks += 1
        if not text:
            failures.append(f"Model row {row}: missing line label")
            continue
        for col in range(2, last_col + 1):
            cell = model.cell(row=row, column=col)
            formula = cell.value
            checks += 1
            if cell.data_type != "f" or not isinstance(formula, str) or not formula.startswith("="):
                if isinstance(formula, DataTableFormula):
                    formula = "what-if Data Table"
                elif isinstance(formula, ArrayFormula):
                    formula = "array formula"
                failures.append(
                    f"Model {text} month {col - 1}: value is not a formula ({formula!r})"
                )
                continue
            functions, outside = _formula_parts(formula, check_rows)
            for fn in functions:
                checks += 1
                if fn.upper() not in _ALLOWED_FUNCTIONS:
                    failures.append(
                        f"Model {text} month {col - 1}: forbidden function {fn} in {formula}"
                    )
            if text.startswith("check_"):
                checks += 1
                if not outside:
                    failures.append(
                        f"Model {text} month {col - 1}: check does not reference "
                        f"the model ({formula})"
                    )
            if _is_input_styled(cell):
                failures.append(
                    f"Model {text} month {col - 1}: calculation cell carries the input colour"
                )

    checks += 1
    if not check_rows:
        failures.append(
            "Model sheet has no check_ row: add at least one self-check that evaluates to zero"
        )

    check_counter, checks = _named_input_failures(wb, checks)
    failures.extend(check_counter)

    sheet_name_failures, checks = _sheet_defined_name_failures(wb, checks)
    failures.extend(sheet_name_failures)

    data_table_failures, checks = _data_table_failures(wb, checks)
    failures.extend(data_table_failures)

    return StructureReport(passed=not failures, failures=failures, checks_run=checks)
