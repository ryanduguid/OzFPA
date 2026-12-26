from __future__ import annotations

import math
from collections.abc import Iterable, Sequence
from numbers import Integral, Number
from pathlib import Path
from typing import Any

import pandas as pd
from openpyxl.utils import get_column_letter

from pyfpa.io.atomic import staged_output

_REQUIRED_COLUMNS = {"revenue", "ebitda", "net_income", "ending_cash"}


def _require_finite(value: Any) -> None:
    try:
        if isinstance(value, Integral) or math.isfinite(value):
            return
    except (TypeError, ValueError, OverflowError):
        pass
    raise ValueError("financial reporting values must be finite numbers")


def _money(value: int | float) -> str:
    _require_finite(value)
    sign = "-" if value < 0 else ""
    if isinstance(value, Integral):
        return f"{sign}${abs(int(value)):,}"
    return f"{sign}${abs(value):,.0f}"


def _total(values: Iterable[int | float]) -> int | float:
    return sum(int(value) if isinstance(value, Integral) else value for value in values)


def _weeks_text(weeks: list[int]) -> str:
    if not weeks:
        return "none"
    if len(weeks) == 1:
        return f"1 (week {weeks[0]})"
    listed = ", ".join(str(week) for week in weeks[:-1]) + f" and {weeks[-1]}"
    return f"{len(weeks)} (weeks {listed})"


def to_briefing_md(
    forecast_df: pd.DataFrame,
    *,
    title: str = "Cash Flow Briefing",
    runway: dict[str, Any] | None = None,
) -> str:
    """Render a monthly forecast as a board-style markdown briefing.

    Expects columns: revenue, ebitda, net_income, ending_cash. If `runway`
    (the dict from cash13.runway_summary) is provided, a 13-week section is added.
    """
    missing = _REQUIRED_COLUMNS - set(forecast_df.columns)
    if missing:
        raise ValueError(f"forecast_df missing required columns: {sorted(missing)}")
    if forecast_df.empty:
        # Ending cash is read with .iloc[-1], which raises IndexError on an empty
        # frame. Refuse it the way a missing column is refused, rather than failing
        # inside the headline block.
        raise ValueError("forecast_df has no rows to brief")
    df = forecast_df
    for column in _REQUIRED_COLUMNS:
        for value in df[column]:
            _require_finite(value)
    lines = [f"# {title}", "", "## Headline", ""]
    lines += [
        f"- **Revenue:** {_money(_total(df['revenue']))}",
        f"- **EBITDA:** {_money(_total(df['ebitda']))}",
        f"- **Net income:** {_money(_total(df['net_income']))}",
        f"- **Ending cash:** {_money(df['ending_cash'].iloc[-1])}",
        "",
    ]

    if runway is not None:
        first_neg = runway["first_negative_week"]
        first_neg_text = f"week {first_neg}" if first_neg is not None else "none"
        lines += [
            "## 13-Week Cash Runway",
            "",
            f"- **Trough:** {_money(runway['min_cash'])} (week {runway['min_week']})",
            f"- **First negative week:** {first_neg_text}",
        ]
        # A hand-built runway without the key keeps the briefing it had before.
        if "negative_weeks" in runway:
            lines.append(f"- **Weeks below zero:** {_weeks_text(runway['negative_weeks'])}")
        lines.append("")

    lines += [
        "## Monthly",
        "",
        "| Month | Revenue | EBITDA | Net Income | Ending Cash |",
        "|---|---|---|---|---|",
    ]
    columns = ["revenue", "ebitda", "net_income", "ending_cash"]
    for period, revenue, ebitda, net_income, ending_cash in df[columns].itertuples(name=None):
        lines.append(
            f"| {period} | {_money(revenue)} | {_money(ebitda)} | "
            f"{_money(net_income)} | {_money(ending_cash)} |"
        )
    return "\n".join(lines) + "\n"


_NULLABLE_COMPARISON_COLUMNS = frozenset(
    {"first_negative_week", "first_headroom_breach_week", "first_min_liquidity_breach_week"}
)


def _validate_excel_frame(frame: pd.DataFrame, *, nullable_columns: frozenset[str] = frozenset()) -> None:
    for column, series in frame.items():
        if str(column) not in nullable_columns and series.isna().any():
            raise ValueError("forecast values must be finite; missing cells are not reportable")
        for value in series:
            if isinstance(value, Number):
                _require_finite(value)


def _excel_const(value: float) -> str:
    """Format a finite numeric constant for an Excel formula."""
    _require_finite(value)
    if value == 0:
        return "0"
    return f"{float(value):.15g}".upper()


def _require_cfg_const(value: Any, name: str, *, non_negative: bool = False) -> str:
    if value is None:
        raise ValueError(f"cash13_config.{name} is required for Excel formulas")
    _require_finite(value)
    if non_negative and value < 0:
        raise ValueError(f"cash13_config.{name} must be non-negative")
    return _excel_const(value)


def _apply_debt_formulas(sheet: Any, rows: range, cols: dict[str, str], cfg: Any) -> None:
    opening_drawn = _require_cfg_const(cfg.opening_drawn, "opening_drawn", non_negative=True)
    limit = _require_cfg_const(cfg.facility_limit, "facility_limit", non_negative=True)
    rate = (
        _require_cfg_const(cfg.facility_rate, "facility_rate", non_negative=True)
        if "facility_interest" in cols
        else None
    )
    r_c, d_c = cols["receipts"], cols["disbursements"]
    draw_c, repay_c = cols["facility_draws"], cols["facility_repayments"]
    net_c, end_c = cols["net_cash"], cols["ending_cash"]
    drawn_c, avail_c, head_c = cols["drawn_balance"], cols["available_facility"], cols["headroom"]
    for r in rows:
        prev_drawn = opening_drawn if r == 2 else f"{drawn_c}{r - 1}"
        if rate is not None:
            int_c = cols["facility_interest"]
            sheet[f"{int_c}{r}"] = f"={prev_drawn}*{rate}/52"
            sheet[f"{net_c}{r}"] = f"=({r_c}{r}-{d_c}{r}-{int_c}{r})+({draw_c}{r}-{repay_c}{r})"
        else:
            sheet[f"{net_c}{r}"] = f"=({r_c}{r}-{d_c}{r})+({draw_c}{r}-{repay_c}{r})"
        sheet[f"{drawn_c}{r}"] = f"={prev_drawn}+{draw_c}{r}-{repay_c}{r}"
        sheet[f"{avail_c}{r}"] = f"={limit}-{drawn_c}{r}"
        sheet[f"{head_c}{r}"] = f"={end_c}{r}+{avail_c}{r}"


def _apply_plain_formulas(sheet: Any, rows: range, cols: dict[str, str], cfg: Any) -> None:
    r_c, d_c = cols["receipts"], cols["disbursements"]
    net_c, end_c = cols["net_cash"], cols["ending_cash"]
    limit = (
        _require_cfg_const(cfg.facility_limit, "facility_limit", non_negative=True)
        if "headroom" in cols
        else None
    )
    for r in rows:
        sheet[f"{net_c}{r}"] = f"={r_c}{r}-{d_c}{r}"
        if limit is not None:
            sheet[f"{cols['headroom']}{r}"] = f"={end_c}{r}+{limit}"


def _apply_cash13_formulas(sheet: Any, forecast_df: pd.DataFrame, cfg: Any) -> None:
    """Write recalculating Excel formulas for derived 13-week Forecast columns."""
    cols = {str(name): get_column_letter(idx) for idx, name in enumerate(forecast_df.columns, start=2)}
    rows = range(2, len(forecast_df) + 2)
    opening_cash = _require_cfg_const(cfg.opening_cash, "opening_cash")
    floor = (
        _require_cfg_const(cfg.min_liquidity, "min_liquidity", non_negative=True)
        if "min_liquidity_breach" in cols
        else None
    )
    if "drawn_balance" in cols:
        _apply_debt_formulas(sheet, rows, cols, cfg)
    else:
        _apply_plain_formulas(sheet, rows, cols, cfg)
    net_c, end_c = cols["net_cash"], cols["ending_cash"]
    for r in rows:
        prev_cash = opening_cash if r == 2 else f"{end_c}{r - 1}"
        sheet[f"{end_c}{r}"] = f"={prev_cash}+{net_c}{r}"
    if floor is not None:
        liq_c = cols.get("headroom", end_c)
        breach_c = cols["min_liquidity_breach"]
        for r in rows:
            sheet[f"{breach_c}{r}"] = f"=ROUND({liq_c}{r},2)<ROUND({floor},2)"


def forecast_to_excel(
    forecast_df: pd.DataFrame, path: str | Path, comparison: pd.DataFrame | None = None,
    *, overwrite: bool = True, notes: Sequence[str] = (), cash13_config: Any = None,
) -> None:
    """Write a forecast DataFrame to an .xlsx workbook (sheet 'Forecast').

    When `cash13_config` is provided, derived Forecast columns (`net_cash`,
    `ending_cash`, `facility_interest`, `drawn_balance`, `available_facility`,
    `headroom` and `min_liquidity_breach`) are written as recalculating Excel
    formulas. A scenario `comparison` from `compare_scenarios` adds a 'Scenarios'
    sheet with one row a scenario, each list of weeks written as comma-separated
    numbers. Any `notes` fill a 'Notes' sheet, one a row. An existing file is
    replaced unless `overwrite` is false."""
    # The stream carries no suffix, so pandas always writes xlsx bytes.
    if Path(path).suffix.lower() != ".xlsx":
        raise ValueError(f"forecast_to_excel writes .xlsx only, not {Path(path).name}")
    _validate_excel_frame(forecast_df)
    if comparison is not None:
        _validate_excel_frame(comparison, nullable_columns=_NULLABLE_COMPARISON_COLUMNS)
    with staged_output(path, overwrite=overwrite) as staged:
        with staged.open("wb") as stream:
            if comparison is None and not notes and cash13_config is None:
                forecast_df.to_excel(stream, sheet_name="Forecast")
                return
            with pd.ExcelWriter(stream, engine="openpyxl") as writer:
                forecast_df.to_excel(writer, sheet_name="Forecast")
                if cash13_config is not None:
                    _apply_cash13_formulas(writer.sheets["Forecast"], forecast_df, cash13_config)
                if comparison is not None:
                    comparison.map(
                        lambda cell: ", ".join(map(str, cell)) if isinstance(cell, list) else cell
                    ).to_excel(writer, sheet_name="Scenarios")
                    _text_cells(writer.sheets["Scenarios"], comparison.index.nlevels)
                if notes:
                    # A control character has no place in a cell.
                    lines = ["".join(ch if ch.isprintable() else " " for ch in note) for note in notes]
                    pd.DataFrame({"note": lines}).to_excel(writer, sheet_name="Notes", index=False)
                    _text_cells(writer.sheets["Notes"], 1)


def _text_cells(sheet: Any, columns: int) -> None:
    """Keep labels as text, including formula and error spellings."""
    for row in sheet.iter_rows(max_col=columns):
        for cell in row:
            if cell.data_type in {"f", "e"}:
                cell.data_type = "s"
