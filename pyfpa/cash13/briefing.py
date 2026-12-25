"""A single-file HTML briefing of the 13-week cash forecast.

The page loads nothing: its CSS is inline and allowed by hash in a
Content-Security-Policy that refuses every other resource, and it carries no
script. Every figure comes from ``cash13_forecast`` and ``runway_summary``,
except the largest inflows and outflows, which total each line's
``expand_flow`` amounts: the weekly amounts the forecast sums. Lines past the
fifth are totalled in an 'Other lines' row, so each table sums to the window's
receipts or disbursements. Every text value is HTML-escaped.
"""
from __future__ import annotations

import base64
import hashlib
from datetime import date, timedelta
from html import escape
from typing import Any

import pandas as pd

from pyfpa.cash13.flows import expand_flow
from pyfpa.cash13.schemas import Cash13Config, WeeklyFlow

# The light palette by role: platinum canvas, black text and headings, Tyrian
# purple header cells, crimson for weeks that need attention, dark gold rules.
# Amounts and dates never wrap; long line names may.
_CSS = """
@page { size: A4; margin: 14mm; }
body { margin: 0 auto; max-width: 182mm; padding: 6mm; background: #E5E4E2; color: #000000;
  font: 10pt/1.4 system-ui, sans-serif; }
h1 { font-size: 16pt; margin: 0 0 2mm; }
h2 { font-size: 12pt; margin: 6mm 0 2mm; }
table { border-collapse: collapse; width: 100%; margin-bottom: 4mm; font-variant-numeric: tabular-nums; }
caption { text-align: left; font-weight: bold; padding-bottom: 1mm; }
th, td { border-bottom: 1px solid #9B7735; padding: 1mm 2mm; text-align: left; }
thead th { background: #66023C; color: #E5E4E2; }
.num { text-align: right; white-space: nowrap; }
.date { white-space: nowrap; }
th + td:last-child { text-align: right; }
tbody th { overflow-wrap: anywhere; }
tr.flag th, tr.flag td { background: #990024; color: #E5E4E2; }
tr.low th, tr.low td { font-weight: bold; }
th, td { print-color-adjust: exact; -webkit-print-color-adjust: exact; }
@media print { body { background: none; padding: 0; max-width: none; font-size: 8.5pt; }
  thead { display: table-header-group; } tr { break-inside: avoid; } }
"""
_CSS_HASH = base64.b64encode(hashlib.sha256(_CSS.encode("utf-8")).digest()).decode("ascii")
_CSP = f"default-src 'none'; style-src 'sha256-{_CSS_HASH}'; base-uri 'none'; form-action 'none'"
_MONTHS = ("Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec")
_LARGEST = 5
_TITLE = "13-week cash briefing"


def _money(value: float) -> str:
    """Australian dollars to the cent, with a leading minus sign when negative."""
    cents = round(value, 2)
    text = f"${abs(cents):,.2f}"
    return f"-{text}" if cents < 0 else text


def _require_whole_cents(cfg: Cash13Config) -> None:
    """Refuse sub-cent money inputs: ``_money`` rounds each figure on its own, so they would not foot."""
    amounts = [
        ("opening_cash", cfg.opening_cash),
        ("opening_drawn", cfg.opening_drawn),
        ("headroom_buffer", cfg.headroom_buffer),
    ]
    if cfg.facility_limit is not None:
        amounts.append(("facility_limit", cfg.facility_limit))
    if cfg.min_cash is not None:
        amounts.append(("min_cash", cfg.min_cash))
    if cfg.min_liquidity is not None:
        amounts.append(("min_liquidity", cfg.min_liquidity))
    flow_groups = (
        ("receipts", cfg.receipts),
        ("disbursements", cfg.disbursements),
        ("facility_draws", cfg.facility_draws),
        ("facility_repayments", cfg.facility_repayments),
    )
    amounts += [(f"{kind} flow '{flow.name}' amount", flow.amount)
                for kind, flows in flow_groups for flow in flows]
    for field, value in amounts:
        if round(value, 2) != value:
            raise ValueError(f"{field} is {value}; the briefing needs amounts to the cent")


def _day(day: date) -> str:
    return f"{day.day} {_MONTHS[day.month - 1]} {day.year}"


def _start(cfg: Cash13Config, week: int) -> date | None:
    return None if cfg.window_start is None else cfg.window_start + timedelta(weeks=week - 1)


def _week(cfg: Cash13Config, week: int) -> str:
    start = _start(cfg, week)
    return f"week {week}" if start is None else f"week {week}, starting {_day(start)}"


def _weeks(weeks: list[int]) -> str:
    return ", ".join(str(week) for week in weeks) or "none"


def _cell(text: str, *, css: str = "", tag: str = "td", scope: str = "") -> str:
    attrs = (f' scope="{scope}"' if scope else "") + (f' class="{css}"' if css else "")
    return f"<{tag}{attrs}>{escape(text)}</{tag}>"


def _table(caption: str, headers: list[tuple[str, bool]], rows: list[str]) -> str:
    head = "".join(_cell(text, css="num" if num else "", tag="th", scope="col") for text, num in headers)
    return (f"<table><caption>{escape(caption)}</caption><thead><tr>{head}</tr></thead>"
            f"<tbody>{''.join(rows)}</tbody></table>")


def _flow_table(caption: str, cfg: Cash13Config, flows: list[WeeklyFlow]) -> str:
    totals: dict[str, float] = {}
    for flow in flows:
        totals[flow.name] = totals.get(flow.name, 0.0) + sum(expand_flow(flow, cfg.weeks, cfg.window_start))
    ranked = sorted(((name, total) for name, total in totals.items() if total), key=lambda item: (-item[1], item[0]))
    if len(ranked) > _LARGEST:
        ranked[_LARGEST:] = [("Other lines", sum(total for _, total in ranked[_LARGEST:]))]
    rows = [f"<tr>{_cell(name, tag='th', scope='row')}{_cell(_money(total), css='num')}</tr>"
            for name, total in ranked] or [f"<tr>{_cell('None in the window', tag='th', scope='row')}"
                                           f"{_cell('', css='num')}</tr>"]
    return _table(caption, [("Line", False), ("Total in the window", True)], rows)


def cash13_briefing_html(cfg: Cash13Config, weekly: pd.DataFrame, runway: dict[str, Any], *, title: str) -> str:
    """Render ``cash13_forecast(cfg)`` and its ``runway_summary`` as one self-contained HTML page.

    Raises ``ValueError`` for a money input that is not a whole number of cents.
    """
    _require_whole_cents(cfg)
    title = title if title.strip() else _TITLE
    facility = "headroom" in weekly.columns
    debt = "drawn_balance" in weekly.columns
    # Amounts are right-aligned and never wrap; the sentence and the week lists may wrap.
    key = [
        ("Opening cash", _money(cfg.opening_cash), "num"),
        (f"Closing cash, end of week {cfg.weeks}", _money(float(weekly["ending_cash"].iloc[-1])), "num"),
        ("Lowest closing cash", f"{_money(runway['min_cash'])} in {_week(cfg, runway['min_week'])}", ""),
        ("Weeks below zero", _weeks(runway["negative_weeks"]), ""),
    ]
    if facility:
        key.append(("Facility limit", _money(cfg.facility_limit or 0.0), "num"))
        if debt:
            key += [
                ("Opening drawn debt", _money(cfg.opening_drawn), "num"),
                (f"Closing drawn debt, end of week {cfg.weeks}", _money(float(weekly["drawn_balance"].iloc[-1])), "num"),
            ]
        key += [
            ("Lowest headroom", _money(runway["min_headroom"]), "num"),
            (f"Weeks headroom is below the {_money(cfg.headroom_buffer)} buffer",
             _weeks(runway["headroom_breach_weeks"]), ""),
        ]
    # The floor applies to headroom with a facility, otherwise to closing cash.
    short: list[int] = []
    if cfg.min_liquidity is not None:
        short = weekly.index[weekly["min_liquidity_breach"]].tolist()
        key.append((f"Weeks liquidity is below the {_money(cfg.min_liquidity)} floor", _weeks(short), ""))
    columns = (
        ["receipts", "disbursements", "net_cash", "ending_cash"]
        + (["drawn_balance", "available_facility"] if debt else [])
        + (["headroom"] if facility else [])
    )
    headers = [("Week", False)] + ([("Starting", False)] if cfg.window_start is not None else []) + [
        (label, True) for label in ("Receipts", "Disbursements", "Net movement", "Closing cash")
    ] + ([("Drawn debt", True), ("Available facility", True)] if debt else []) + (
        [("Headroom", True)] if facility else []
    ) + [("Note", False)]
    negative = set(runway["negative_weeks"])
    breach = set(runway.get("headroom_breach_weeks", []))
    rows = []
    for week, line in zip(weekly.index.tolist(), weekly[columns].to_dict("records")):
        start = _start(cfg, week)
        notes = [text for flag, text in ((week == runway["min_week"], "Lowest week"), (week in negative, "Below zero"),
                                         (week in breach, "Headroom below buffer"),
                                         (week in short, "Liquidity below floor")) if flag]
        css = "flag" if week in negative or week in breach or week in short else "low" if week == runway["min_week"] else ""
        cells = (_cell(str(week), tag="th", scope="row") + ("" if start is None else _cell(_day(start), css="date"))
                 + "".join(_cell(_money(line[column]), css="num") for column in columns) + _cell("; ".join(notes)))
        rows.append(f'<tr class="{css}">{cells}</tr>' if css else f"<tr>{cells}</tr>")
    summary = "".join(f"<tr>{_cell(label, tag='th', scope='row')}{_cell(value, css=kind)}</tr>"
                      for label, value, kind in key)
    if debt:
        note = "<p>Closing cash includes declared facility draws and repayments; headroom is closing cash plus unused facility credit.</p>\n"
    elif facility:
        note = "<p>Closing cash is the raw position: the forecast draws nothing on the facility.</p>\n"
    else:
        note = ""
    if cfg.notes:
        items = "".join(f"<li>{escape(text)}</li>" for text in cfg.notes)
        note += f"<h2>Check before relying on this forecast</h2>\n<ul>{items}</ul>\n"
    return (
        "<!DOCTYPE html>\n"
        '<html lang="en-AU">\n<head>\n<meta charset="utf-8">\n'
        f'<meta http-equiv="Content-Security-Policy" content="{_CSP}">\n'
        '<meta name="viewport" content="width=device-width, initial-scale=1">\n'
        f"<title>{escape(title)}</title>\n<style>{_CSS}</style>\n</head>\n<body>\n"
        f"<h1>{escape(title)}</h1>\n"
        f"<h2>At a glance</h2>\n<table><caption>Key figures</caption><tbody>{summary}</tbody></table>\n{note}"
        f"<h2>Week by week</h2>\n{_table('Weekly cash movement', headers, rows)}\n"
        "<h2>Largest lines</h2>\n"
        f"{_flow_table('Largest inflows', cfg, cfg.receipts)}\n"
        f"{_flow_table('Largest outflows', cfg, cfg.disbursements)}\n"
        "</body>\n</html>\n"
    )
