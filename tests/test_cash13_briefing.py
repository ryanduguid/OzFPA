import base64
import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

import pyfpa.cash13.briefing as briefing
from pyfpa.cash13.briefing import _money, _table

ROOT = Path(__file__).resolve().parents[1]

# Synthetic figures only: no client data. Headroom is closing cash plus the $1,000 limit, so week 1 sits exactly on
# the $1,500 buffer (not flagged), week 2 closes at exactly $0 (below the buffer, not below zero), week 4 is the
# lowest and below both, and week 5 is below the buffer only. 'Fake tax' ties 'Fake rent' and 'Fake fees' ties
# 'Fake bank charges'; each tie is listed before the line that wins it on name, and the fees fall into 'Other lines'.
FIVE_WEEKS = """\
opening_cash: 1700
weeks: 5
window_start: 2027-01-04
facility_limit: 1000
headroom_buffer: 1500
receipts:
  - {name: Fake customer receipts, amount: 1500, start_week: 3}
  - {name: Fake zero line, amount: 0, start_week: 1, recurrence: weekly}
  - {name: Fake customer receipts, amount: 500, start_week: 3}
  - {name: Fake grant, amount: 300, start_week: 5}
  - {name: Fake late line, amount: 900, start_week: 9}
disbursements:
  - {name: Fake wages, amount: 700, start_week: 1}
  - {name: Fake tax, amount: 500, start_week: 2}
  - {name: Fake rent, amount: 500, start_week: 1}
  - {name: Fake wages, amount: 1000, start_week: 4}
  - {name: Fake supplies, amount: 800, start_week: 4}
  - {name: Fake fees, amount: 200, start_week: 4}
  - {name: Fake bank charges, amount: 200, start_week: 4}
  - {name: Fake subscriptions, amount: 50, start_week: 4}
"""
# Undated, no facility, no week below zero: the lowest week is only bold. Exactly 5 outflow lines need no
# 'Other lines' row.
UNDATED = """\
opening_cash: 1000
weeks: 3
receipts:
  - {name: Fake receipt, amount: 200, start_week: 3}
disbursements:
""" + "".join(f"  - {{name: Fake payment {letter}, amount: 80, start_week: 2}}\n" for letter in "EDCBA")
HOSTILE = """\
opening_cash: 1000
weeks: 3
disbursements:
  - {name: "<script>alert(\\"x\\")</script> & 'rent'", amount: 1500.5, start_week: 2}
"""


def _config(tmp_path: Path, text: str) -> Path:
    path = tmp_path / "cash13.yaml"
    path.write_text(text, encoding="utf-8")
    return path


def _brief(run_cli, tmp_path: Path, config: Path, out: Path, *extra: str):
    result = run_cli("cash13-briefing", str(tmp_path), "--config", str(config), "--out", str(out), *extra)
    return result, json.loads(result.stdout)


def _page(run_cli, tmp_path: Path, text: str, *extra: str) -> str:
    result, _ = _brief(run_cli, tmp_path, _config(tmp_path, text), tmp_path / "brief.html", *extra)
    assert result.returncode == 0, result.stdout
    return (tmp_path / "brief.html").read_text(encoding="utf-8")


def _row(cells: str, css: str = "") -> str:
    return f'<tr class="{css}">{cells}</tr>' if css else f"<tr>{cells}</tr>"


def _num(*amounts: str) -> str:
    return "".join(f'<td class="num">{amount}</td>' for amount in amounts)


def _flows(caption: str, *lines: tuple[str, str]) -> str:
    rows = "".join(f'<tr><th scope="row">{name}</th><td class="num">{total}</td></tr>' for name, total in lines)
    return (f'<table><caption>{caption}</caption><thead><tr><th scope="col">Line</th>'
            f'<th scope="col" class="num">Total in the window</th></tr></thead><tbody>{rows}</tbody></table>')


def test_key_figures_hold_each_figure_in_its_own_row(tmp_path, run_cli):
    page = _page(run_cli, tmp_path, FIVE_WEEKS)
    assert ("<table><caption>Key figures</caption><tbody>"
            '<tr><th scope="row">Opening cash</th><td class="num">$1,700.00</td></tr>'
            '<tr><th scope="row">Closing cash, end of week 5</th><td class="num">$50.00</td></tr>'
            '<tr><th scope="row">Lowest closing cash</th><td>-$250.00 in week 4, starting 25 Jan 2027</td></tr>'
            '<tr><th scope="row">Weeks below zero</th><td>4</td></tr>'
            '<tr><th scope="row">Facility limit</th><td class="num">$1,000.00</td></tr>'
            '<tr><th scope="row">Lowest headroom</th><td class="num">$750.00</td></tr>'
            '<tr><th scope="row">Weeks headroom is below the $1,500.00 buffer</th><td>2, 4, 5</td></tr>'
            "</tbody></table>\n"
            "<p>Closing cash is the raw position: the forecast draws nothing on the facility.</p>") in page


def test_each_week_row_puts_each_amount_in_its_column(tmp_path, run_cli):
    page = _page(run_cli, tmp_path, FIVE_WEEKS)
    head = "".join(f'<th scope="col">{text}</th>' for text in ("Week", "Starting")) + "".join(
        f'<th scope="col" class="num">{text}</th>'
        for text in ("Receipts", "Disbursements", "Net movement", "Closing cash", "Headroom")) + '<th scope="col">Note</th>'
    rows = [
        # Headroom exactly on the buffer is not flagged.
        _row('<th scope="row">1</th><td class="date">4 Jan 2027</td>'
             + _num("$0.00", "$1,200.00", "-$1,200.00", "$500.00", "$1,500.00") + "<td></td>"),
        # Closing cash of exactly $0 is not below zero, but headroom is below the buffer.
        _row('<th scope="row">2</th><td class="date">11 Jan 2027</td>'
             + _num("$0.00", "$500.00", "-$500.00", "$0.00", "$1,000.00") + "<td>Headroom below buffer</td>", "flag"),
        _row('<th scope="row">3</th><td class="date">18 Jan 2027</td>'
             + _num("$2,000.00", "$0.00", "$2,000.00", "$2,000.00", "$3,000.00") + "<td></td>"),
        _row('<th scope="row">4</th><td class="date">25 Jan 2027</td>'
             + _num("$0.00", "$2,250.00", "-$2,250.00", "-$250.00", "$750.00")
             + "<td>Lowest week; Below zero; Headroom below buffer</td>", "flag"),
        _row('<th scope="row">5</th><td class="date">1 Feb 2027</td>'
             + _num("$300.00", "$0.00", "$300.00", "$50.00", "$1,050.00") + "<td>Headroom below buffer</td>", "flag"),
    ]
    assert (f"<table><caption>Weekly cash movement</caption><thead><tr>{head}</tr></thead>"
            f"<tbody>{''.join(rows)}</tbody></table>") in page


def test_largest_lines_rank_by_amount_then_name_and_foot_to_the_totals(tmp_path, run_cli):
    page = _page(run_cli, tmp_path, FIVE_WEEKS)
    # Lines with the same name are totalled; zero lines and lines outside the window are left out.
    assert _flows("Largest inflows", ("Fake customer receipts", "$2,000.00"), ("Fake grant", "$300.00")) in page
    # Total disbursements are $3,950.00: $1,200.00 + $500.00 + $2,250.00.
    assert _flows("Largest outflows", ("Fake wages", "$1,700.00"), ("Fake supplies", "$800.00"),
                  ("Fake rent", "$500.00"), ("Fake tax", "$500.00"), ("Fake bank charges", "$200.00"),
                  ("Other lines", "$250.00")) in page
    assert "Fake zero line" not in page and "Fake late line" not in page


def test_a_lowest_week_that_is_not_flagged_is_only_bold(tmp_path, run_cli):
    page = _page(run_cli, tmp_path, UNDATED)
    assert ('<tbody><tr><th scope="row">1</th>' + _num("$0.00", "$0.00", "$0.00", "$1,000.00") + "<td></td></tr>"
            '<tr class="low"><th scope="row">2</th>' + _num("$0.00", "$400.00", "-$400.00", "$600.00")
            + "<td>Lowest week</td></tr>") in page
    assert ('<tr><th scope="row">Lowest closing cash</th><td>$600.00 in week 2</td></tr>'
            '<tr><th scope="row">Weeks below zero</th><td>none</td></tr></tbody>') in page
    assert "Starting" not in page and "Headroom" not in page and "raw position" not in page
    assert _flows("Largest outflows", *((f"Fake payment {letter}", "$80.00") for letter in "ABCDE")) in page


def test_an_undated_week_below_zero_without_a_facility(tmp_path, run_cli):
    page = _page(run_cli, tmp_path, HOSTILE)
    assert '<tr><th scope="row">Lowest closing cash</th><td>-$500.50 in week 2</td></tr>' in page
    assert '<tr><th scope="row">Weeks below zero</th><td>2, 3</td></tr>' in page
    assert ('<tr class="flag"><th scope="row">2</th>' + _num("$0.00", "$1,500.50", "-$1,500.50", "-$500.50")
            + "<td>Lowest week; Below zero</td></tr>") in page
    assert ('<caption>Largest inflows</caption><thead><tr><th scope="col">Line</th><th scope="col" class="num">'
            'Total in the window</th></tr></thead><tbody><tr><th scope="row">None in the window</th>'
            '<td class="num"></td></tr></tbody>') in page


def test_every_label_title_and_caption_is_escaped(tmp_path, run_cli):
    title = "Board \"pack\" <img src=x onerror=alert(1)> & 'co'"
    page = _page(run_cli, tmp_path, HOSTILE, "--title", title)
    assert "<script" not in page and "<img" not in page
    assert '<th scope="row">&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &#x27;rent&#x27;</th>' in page
    escaped = "Board &quot;pack&quot; &lt;img src=x onerror=alert(1)&gt; &amp; &#x27;co&#x27;"
    assert f"<title>{escaped}</title>" in page and f"<h1>{escaped}</h1>" in page
    assert _table("<b>& 'x'", [], []).startswith("<table><caption>&lt;b&gt;&amp; &#x27;x&#x27;</caption>")


def test_a_blank_title_falls_back_to_the_default(tmp_path, run_cli):
    for title in ("", "  "):
        page = _page(run_cli, tmp_path, UNDATED, "--title", title, "--overwrite")
        assert "<title>13-week cash briefing</title>" in page and "<h1>13-week cash briefing</h1>" in page


def test_the_briefing_references_no_network_resource(tmp_path, run_cli):
    page = _page(run_cli, tmp_path, FIVE_WEEKS)
    # The one 'http' is the Content-Security-Policy meta tag's http-equiv attribute.
    assert re.findall(r"http(?!-equiv=)", page, re.IGNORECASE) == []
    for marker in ("//", "src=", "@import", "url(", "<script", "<link", "<img"):
        assert marker not in page.lower(), marker
    style = page.split("<style>")[1].split("</style>")[0]
    digest = base64.b64encode(hashlib.sha256(style.encode("utf-8")).digest()).decode("ascii")
    assert (f'content="default-src \'none\'; style-src \'sha256-{digest}\'; base-uri \'none\'; '
            "form-action 'none'\"") in page


def test_the_same_input_gives_byte_identical_output_across_processes(tmp_path):
    config = _config(tmp_path, FIVE_WEEKS)
    pages = []
    for seed in ("1", "2"):
        out = tmp_path / f"brief-{seed}.html"
        result = subprocess.run(
            [sys.executable, "-m", "pyfpa.cli", "cash13-briefing", str(tmp_path), "--config", str(config),
             "--out", str(out)],
            cwd=ROOT, env={**os.environ, "PYTHONHASHSEED": seed}, capture_output=True, text=True, check=False,
            timeout=120,
        )
        assert result.returncode == 0, result.stdout + result.stderr
        pages.append(out.read_bytes())
    assert pages[0] == pages[1]
    assert b"\r\n" not in pages[0]


def test_an_existing_file_is_kept_unless_overwrite_is_passed(tmp_path, run_cli):
    config = _config(tmp_path, FIVE_WEEKS)
    out = tmp_path / "brief.html"
    out.write_bytes(b"keep")
    result, payload = _brief(run_cli, tmp_path, config, out)
    assert result.returncode == 1
    assert payload["error"]["message"] == "brief.html already exists; pass --overwrite to replace it"
    assert out.read_bytes() == b"keep"
    result, _ = _brief(run_cli, tmp_path, config, out, "--overwrite")
    assert result.returncode == 0
    assert out.read_bytes().startswith(b"<!DOCTYPE html>")
    alias = tmp_path / "config.html"
    alias.write_bytes(config.read_bytes())
    result, payload = _brief(run_cli, tmp_path, alias, alias, "--overwrite")
    assert payload["error"]["message"] == "the briefing must not overwrite the configuration"
    assert alias.read_bytes() == config.read_bytes()


def test_a_file_created_after_the_check_is_not_replaced(tmp_path, run_cli, monkeypatch):
    # Exclusive create: a file that appears between the existence check and the write survives.
    out = tmp_path / "brief.html"
    render = briefing.cash13_briefing_html

    def render_then_race(*args, **kwargs):
        out.write_bytes(b"keep")
        return render(*args, **kwargs)

    monkeypatch.setattr(briefing, "cash13_briefing_html", render_then_race)
    result, payload = _brief(run_cli, tmp_path, _config(tmp_path, FIVE_WEEKS), out)
    assert result.returncode == 1
    assert payload["error"]["type"] == "invalid_cash13"
    assert out.read_bytes() == b"keep"


def test_a_missing_output_folder_is_created(tmp_path, run_cli):
    out = tmp_path / "new" / "nested" / "brief.html"
    result, payload = _brief(run_cli, tmp_path, _config(tmp_path, FIVE_WEEKS), out)
    assert result.returncode == 0, result.stdout
    assert payload["data"]["briefing_path"] == str(out)
    assert payload["data"]["closing_cash"] == 50.0
    assert payload["data"]["runway"] == {
        "min_cash": -250.0, "min_week": 4, "first_negative_week": 4, "negative_weeks": [4], "min_headroom": 750.0,
        "first_headroom_breach_week": 2, "headroom_breach_weeks": [2, 4, 5],
    }
    assert out.read_bytes().startswith(b"<!DOCTYPE html>")


def test_errors_never_show_the_absolute_path(tmp_path, run_cli):
    folder = tmp_path / "folder"
    folder.mkdir()
    blocker = folder / "blocker"
    blocker.write_text("a file, not a folder", encoding="utf-8")
    config = _config(tmp_path, FIVE_WEEKS)
    cases = [
        (folder / "missing.yaml", folder / "a.html"),
        (tmp_path / "elsewhere.yaml", folder / "b.html"),
        (config, folder / "brief.pdf"),
        (_config(folder, "opening_cash: [1"), folder / "c.html"),
        (config, blocker / "d.html"),
    ]
    messages = []
    for source, out in cases:
        result, payload = _brief(run_cli, folder, source, out)
        assert result.returncode == 1
        assert payload["error"]["type"] == "invalid_cash13"
        messages.append(payload["error"]["message"])
        assert str(tmp_path) not in messages[-1] and str(tmp_path.resolve()) not in messages[-1]
    assert messages[0].endswith(": missing.yaml")
    assert messages[1].endswith(": elsewhere.yaml")
    assert messages[2] == "the briefing must be an .html path"


def test_money_rounds_to_the_cent_without_a_negative_zero():
    assert _money(-0.004) == "$0.00"
    assert _money(-1234.5) == "-$1,234.50"
    assert _money(1234567.891) == "$1,234,567.89"
