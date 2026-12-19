import base64
import hashlib
import json
import re
from pathlib import Path

from pyfpa.cash13.briefing import _money, cash13_briefing_html
from pyfpa.cash13.forecast import cash13_forecast
from pyfpa.cash13.runway import runway_summary
from pyfpa.io.loaders import load_cash13_config

# Synthetic figures only: no client data.
DATED = """\
opening_cash: 42000
window_start: 2026-07-06
facility_limit: 20000
headroom_buffer: 5000
receipts:
  - {name: Customer receipts, amount: 18000, start_week: 1, recurrence: weekly}
  - {name: Grant instalment, amount: 30000, start_week: 6}
  - {name: Customer receipts, amount: 2500, start_week: 9}
disbursements:
  - {name: Wages, amount: 21000, start_week: 1, recurrence: biweekly}
  - {name: Rent, amount: 6500, start_week: 1, recurrence: monthly, anchor_date: 2026-07-01}
  - {name: Supplier bills, amount: 14000, start_week: 1, recurrence: weekly}
  - {name: BAS payment, amount: 26000, start_week: 4}
  - {name: Equipment, amount: 900, start_week: 20}
"""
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


def test_briefing_takes_each_figure_from_the_forecast_and_runway(tmp_path, run_cli):
    config = _config(tmp_path, DATED)
    result, payload = _brief(run_cli, tmp_path, config, tmp_path / "brief.html")
    assert result.returncode == 0, result.stdout
    cfg = load_cash13_config(config)
    weekly = cash13_forecast(cfg)
    runway = runway_summary(weekly, cfg.headroom_buffer)
    assert payload["data"]["runway"] == runway
    assert payload["data"]["closing_cash"] == weekly["ending_cash"].iloc[-1]
    page = (tmp_path / "brief.html").read_text(encoding="utf-8")
    assert page == cash13_briefing_html(cfg, weekly, runway, title="13-week cash briefing")
    assert "<td class=\"num\">$42,000.00</td>" in page
    assert f"<td class=\"num\">{_money(weekly['ending_cash'].iloc[-1])}</td>" in page
    assert f"{_money(runway['min_cash'])} in week {runway['min_week']}, starting " in page
    for column in ("receipts", "disbursements", "net_cash", "ending_cash", "headroom"):
        for value in weekly[column]:
            assert f"<td class=\"num\">{_money(value)}</td>" in page
    # Week 1 starts on window_start, in the Australian day-month-year order.
    assert "<th scope=\"row\">1</th><td>6 Jul 2026</td>" in page
    # Lines are totalled by name and ranked; Equipment falls outside the window.
    inflows = page.split("Largest inflows")[1].split("Largest outflows")[0]
    assert inflows.index("Customer receipts") < inflows.index("Grant instalment")
    assert "$236,500.00" in inflows
    assert "Equipment" not in page
    # Flagged weeks say so in words as well as colour.
    for week in runway["negative_weeks"]:
        assert re.search(rf'<tr class="flag"><th scope="row">{week}</th>.*?Below zero', page)
    assert "Closing cash is the raw position" in page


def test_every_label_and_title_is_escaped(tmp_path, run_cli):
    config = _config(tmp_path, HOSTILE)
    title = "Board \"pack\" <img src=x onerror=alert(1)> & 'co'"
    result, _ = _brief(run_cli, tmp_path, config, tmp_path / "brief.html", "--title", title)
    assert result.returncode == 0, result.stdout
    page = (tmp_path / "brief.html").read_text(encoding="utf-8")
    assert "<script" not in page and "<img" not in page
    assert "&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &#x27;rent&#x27;" in page
    assert "<title>Board &quot;pack&quot; &lt;img src=x onerror=alert(1)&gt; &amp; &#x27;co&#x27;</title>" in page


def test_the_briefing_references_no_network_resource(tmp_path, run_cli):
    config = _config(tmp_path, DATED)
    _brief(run_cli, tmp_path, config, tmp_path / "brief.html")
    page = (tmp_path / "brief.html").read_text(encoding="utf-8")
    # The one 'http' is the Content-Security-Policy meta tag's http-equiv attribute.
    assert re.findall(r"http(?!-equiv=)", page, re.IGNORECASE) == []
    for marker in ("//", "src=", "@import", "url(", "<script", "<link", "<img"):
        assert marker not in page.lower(), marker
    style = page.split("<style>")[1].split("</style>")[0]
    digest = base64.b64encode(hashlib.sha256(style.encode("utf-8")).digest()).decode("ascii")
    assert (f'content="default-src \'none\'; style-src \'sha256-{digest}\'; base-uri \'none\'; '
            "form-action 'none'\"") in page


def test_the_same_input_gives_byte_identical_output(tmp_path, run_cli):
    config = _config(tmp_path, DATED)
    first, second = tmp_path / "first.html", tmp_path / "second.html"
    _brief(run_cli, tmp_path, config, first)
    _brief(run_cli, tmp_path, config, second)
    assert first.read_bytes() == second.read_bytes()
    assert b"\r\n" not in first.read_bytes()


def test_an_existing_file_is_kept_unless_overwrite_is_passed(tmp_path, run_cli):
    config = _config(tmp_path, DATED)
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


def test_errors_never_show_the_absolute_path(tmp_path, run_cli):
    folder = tmp_path / "folder"
    folder.mkdir()
    blocker = folder / "blocker"
    blocker.write_text("a file, not a folder", encoding="utf-8")
    config = _config(tmp_path, DATED)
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


def test_an_undated_forecast_without_a_facility(tmp_path, run_cli):
    config = _config(tmp_path, HOSTILE)
    result, _ = _brief(run_cli, tmp_path, config, tmp_path / "brief.html")
    assert result.returncode == 0
    page = (tmp_path / "brief.html").read_text(encoding="utf-8")
    assert "-$500.50 in week 2</td>" in page
    assert "<td class=\"num\">2, 3</td>" in page
    assert "Starting" not in page and "Headroom" not in page and "raw position" not in page
    assert "None in the window" in page.split("Largest inflows")[1].split("Largest outflows")[0]
    assert '<tr class="flag"><th scope="row">2</th>' in page
    assert '<tr><th scope="row">1</th>' in page


def test_money_rounds_to_the_cent_without_a_negative_zero():
    assert _money(-0.004) == "$0.00"
    assert _money(-1234.5) == "-$1,234.50"
    assert _money(1234567.891) == "$1,234,567.89"
