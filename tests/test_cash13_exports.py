import json
import re
import shutil
from datetime import date, timedelta
from decimal import Decimal
from pathlib import Path
from typing import Any

import pytest
import yaml
from openpyxl import load_workbook

from pyfpa.cash13.exports import (
    cash13_config_from_exports,
    read_aged_export,
    write_cash13_config,
)
from pyfpa.cash13.schemas import Cash13Config
from pyfpa.io.loaders import load_cash13_config
from tests.conftest import call_mcp_tool as _call

DATA = Path(__file__).resolve().parents[1] / "examples/lumbridge-services/data"
START = date(2026, 10, 1)


def _lumbridge(**overrides):
    arguments: dict[str, Any] = {
        "balance_sheet": DATA / "xero_bs.csv", "bank_accounts": ["090"], "window_start": START,
        "receivables": DATA / "aged-receivables.csv", "payables": DATA / "aged-payables.csv",
        "bas_accounts": ["GST", "826"],
    } | overrides
    # The Lumbridge balance sheet is a flat export, which prints no date, so the day before the window is given.
    arguments.setdefault("balance_sheet_date", arguments["window_start"] - timedelta(days=1))
    return cash13_config_from_exports(**arguments)


def _flows(flows):
    return [(flow.name, flow.amount, flow.start_week, flow.recurrence) for flow in flows]


def _csv(tmp_path, text, name="aged.csv"):
    path = tmp_path / name
    path.write_text(text, encoding="utf-8")
    return path


def test_lumbridge_exports_derive_every_flow():
    config, summary = _lumbridge()
    assert config.opening_cash == 30000
    assert config.window_start == START
    assert config.weeks == 13
    # 14 and 21 October are 13 and 20 days after 1 October: weeks 2 and 3.
    assert _flows(config.receipts) == [
        ("OPEN-V Varrock (due 2026-10-14)", 44000.0, 2, "once"),
        ("OPEN-F Falador (due 2026-10-21)", 22000.0, 3, "once"),
    ]
    # GST 12,600 and PAYG withholding 5,000 owed at 30 September, due 28 October (week 4).
    assert _flows(config.disbursements) == [
        ("LB-M01 Fabricated Materials A (due 2026-10-07)", 5500.0, 1, "once"),
        ("LB-M02 Fabricated Materials B (due 2026-10-07)", 7700.0, 1, "once"),
        ("BAS quarter ending 2026-09-30", 17600.0, 4, "once"),
    ]
    assert summary["receipts"] == {"count": 2, "total": 66000.0}
    assert summary["disbursements"] == {"count": 3, "total": 30800.0}
    assert summary["bas"] == {"quarter_end": "2026-09-30", "due_date": "2026-10-28", "amount": 17600.0, "week": 4}
    assumptions = summary["assumptions"]
    assert assumptions[0].startswith("Opening cash is the balance sheet total of 090 as at 2026-09-30 (supplied as "
                                     "balance_sheet_date; the export prints no date), the day before window_start.")
    assert assumptions[1] == (
        "The forecast runs 13 weeks from 2026-10-01, with no facility limit and no headroom buffer; "
        "set facility_limit and headroom_buffer in the config if the business has them.")
    assert assumptions[3] == ("Of the 2 receivables: 2 received in full in the week due, 0 overdue (0.00) "
                              "received in week 1 and 0 due after week 13 (0.00) left out.")
    assert assumptions[4].startswith("Of the 2 payables: 2 paid in full")
    assert assumptions[5] == ("The balance of GST, 826 is the quarterly BAS for the quarter ending 2026-09-30, "
                              "paid on its original due date 2026-10-28, the earliest the rule allows.")
    assert assumptions[-1].startswith("Payroll, super guarantee and other recurring costs are not derived")
    json.dumps(summary, allow_nan=False)


def test_without_aged_exports_or_bas_accounts_only_opening_cash_is_derived():
    config, summary = _lumbridge(receivables=None, payables=None, bas_accounts=None)
    assert config.opening_cash == 30000
    assert config.receipts == [] and config.disbursements == []
    assert summary["bas"] is None
    assert "No aged receivables export was given, so the config holds none." in summary["assumptions"]
    assert "No aged payables export was given, so the config holds none." in summary["assumptions"]
    assert "No BAS accounts were named, so the config holds no GST or PAYG payment." in summary["assumptions"]


def test_overdue_lines_land_in_week_1_and_lines_after_the_window_are_left_out(tmp_path):
    aged = _csv(tmp_path, "Customer,Invoice,Due Date,Due\n"
                          "A,1,2026-09-15,100\nB,2,2026-12-31,250\nC,3,2026-12-30,$1,000.50\n".replace("$1,000.50", '"$1,000.50"'))
    config, summary = _lumbridge(receivables=aged, payables=None, bas_accounts=None)
    # 30 December is 90 days on, the last day of week 13; 31 December is week 14.
    assert _flows(config.receipts) == [
        ("1 A (due 2026-09-15)", 100.0, 1, "once"),
        ("3 C (due 2026-12-30)", 1000.5, 13, "once"),
    ]
    sentence = ("Of the 3 receivables: 1 received in full in the week due, 1 overdue (100.00) received in "
                "week 1 and 1 due after week 13 (250.00) left out.")
    assert sentence in summary["assumptions"]
    out = tmp_path / "cash13.yaml"
    write_cash13_config(out, config, summary["assumptions"])
    assert f"# - {sentence}" in out.read_text(encoding="utf-8").splitlines()


def test_a_bas_refund_is_a_receipt_and_a_nil_balance_adds_nothing(tmp_path):
    sheet = _csv(tmp_path, "Code,Account,Amount\n090,Bank,10\n820,GST,2500\n826,PAYGW,0\n", "bs.csv")
    config, summary = _lumbridge(balance_sheet=sheet, receivables=None, payables=None, bas_accounts=["820"])
    assert _flows(config.receipts) == [("BAS quarter ending 2026-09-30", 2500.0, 4, "once")]
    assert summary["bas"]["amount"] == -2500.0
    assert summary["assumptions"][5] == (
        "The balance of 820 is the quarterly BAS for the quarter ending 2026-09-30, refunded and banked on its "
        "original due date 2026-10-28, the earliest the rule allows.")
    out = tmp_path / "refund.yaml"
    write_cash13_config(out, config, summary["assumptions"])
    assert f"# - {summary['assumptions'][5]}" in out.read_text(encoding="utf-8").splitlines()
    config, summary = _lumbridge(balance_sheet=sheet, receivables=None, payables=None, bas_accounts=["826"])
    assert config.receipts == [] and config.disbursements == []
    assert json.dumps(summary["bas"]["amount"]) == "0.0"
    assert summary["assumptions"][5] == (
        "The balance of 826 is nil, so no BAS is paid or refunded for the quarter ending 2026-09-30.")


def test_a_bas_due_after_the_window_is_left_out():
    config, summary = _lumbridge(receivables=None, payables=None, weeks=3)
    assert config.disbursements == []
    assert summary["bas"]["week"] is None
    assert summary["assumptions"][5].endswith("paid on its original due date 2026-10-28, the earliest the rule "
                                              "allows, after week 3, so it is left out.")


def test_bas_accounts_need_a_quarter_end_balance_sheet():
    with pytest.raises(ValueError, match="2026-10-31 is not one, so its BAS balance would mix 2 quarters"):
        _lumbridge(window_start=date(2026, 11, 1))


@pytest.mark.parametrize(
    ("accounts", "message"),
    [
        ([], "name at least one bank account"),
        (["999"], "bank account '999' is not an account code or name"),
        (["090", "Business Bank Account"], "names an account already listed"),
    ],
)
def test_bank_accounts_must_name_balance_sheet_rows_once(accounts, message):
    with pytest.raises(ValueError, match=message):
        _lumbridge(bank_accounts=accounts)


def test_a_name_on_2_accounts_is_refused(tmp_path):
    sheet = _csv(tmp_path, "Code,Account,Amount\n090,Bank,10\n091,Bank,20\n", "bs.csv")
    with pytest.raises(ValueError, match="bank account 'Bank' names 2 accounts"):
        _lumbridge(balance_sheet=sheet, bank_accounts=["Bank"], bas_accounts=None)


@pytest.mark.parametrize(
    ("text", "message"),
    [
        ("Contact,Invoice,Amount Due\nA,1,5\n", "aged.csv has no 'due date' column; accepted headings: due date"),
        ("Contact,Invoice Number,Bill,Due Date,Due\nA,1,1,2026-10-02,5\n", "aged.csv has 2 'number' columns: invoice number, bill"),
        ("Contact,Invoice,Due Date,Due\nA,1,2026-10-02,5,extra\n", "aged.csv line 2: 5 fields under 4 headings"),
        ("Contact,Invoice,Due Date,Due\nTotal,,,5\n", "line 2: no number, due date; remove title and total rows"),
        ("Contact,Invoice,Due Date,Due\nA,1,2026-10-02,(5)\n", "amount due '\\(5\\)' is not above 0"),
        ("Contact,Invoice,Due Date,Due\nA,1,2026-10-02,0\n", "amount due '0' is not above 0"),
        ("Contact,Invoice,Due Date,Due\nA,1,2026-10-02,5\n\nA,1,2026-10-09,6\n", "line 4: '1' from 'A' appears twice"),
        ("Contact,Invoice,Due Date,Due\nA,1,02 Oct 2026,5\n", "due date '02 Oct 2026' is not YYYY-MM-DD or DD/MM/YYYY"),
        ("Contact,Invoice,Due Date,Due\nA,1,2026-10-02,five\n", "line 2: amount due 'five' is not a number"),
        ("Contact,Invoice,Due Date,Due\nA,1,2026-10-02,NaN\n", "aged.csv line 2: amount due 'NaN' is not a number"),
        ("Contact,Invoice,Due Date,Due\nA,1,2026-10-02,inf\n", "aged.csv line 2: amount due 'inf' is not a number"),
        ("Contact,Invoice,Due Date,Due\nA,1,2026-10-02,1e309\n", "aged.csv line 2: amount due '1e309' is not a number"),
        ("Contact,Invoice,Due Date,Due\nA,1,2026-10-02,-\n", "aged.csv line 2: amount due '-' is not above 0"),
        ("Contact,Invoice,Due Date,Due\nA,1,2026-10-02, \n", "aged.csv line 2: no amount due; remove title"),
    ],
)
def test_aged_exports_refuse_what_they_cannot_map(tmp_path, text, message):
    with pytest.raises(ValueError, match=message):
        read_aged_export(_csv(tmp_path, text))


def test_a_stray_quote_is_refused_rather_than_swallowing_later_rows(tmp_path):
    text = 'Contact,Invoice,Due Date,Due,Notes\nA,1,2026-10-02,5,"open\nB,2,2026-10-09,6,x\n'
    with pytest.raises(ValueError, match="aged.csv line 3: unexpected end of data"):
        read_aged_export(_csv(tmp_path, text))


def test_every_accepted_heading_and_date_form_maps(tmp_path):
    for contact, number, amount in (("Supplier", "Bill", "Balance Due"), ("customer", "bill_number", "Outstanding"),
                                    ("CONTACT", "Invoice  Number", "amount due")):
        aged = _csv(tmp_path, f"{contact},{number},Due Date,{amount}\nA,1,02/10/2026,5\n")
        assert read_aged_export(aged) == [{"contact": "A", "number": "1", "due": date(2026, 10, 2), "amount": 5.0}]


def test_opening_cash_sums_every_named_bank_account(tmp_path):
    sheet = _csv(tmp_path, "Code,Account,Amount\n090,Operating,1000\n091,Savings,250.5\n092,Card,-40\n", "bs.csv")
    config, _ = _lumbridge(balance_sheet=sheet, bank_accounts=["090", "Savings", "092"], receivables=None,
                           payables=None, bas_accounts=None)
    assert config.opening_cash == 1210.5


def test_bank_accounts_sum_to_the_cent(tmp_path):
    # In binary float 39284.02 + 15588.13 is 54872.149999999994.
    sheet = _csv(tmp_path, "Code,Account,Amount\n090,Operating,39284.02\n091,Savings,15588.13\n", "bs.csv")
    config, summary = _lumbridge(balance_sheet=sheet, bank_accounts=["090", "091"], receivables=None,
                                 payables=None, bas_accounts=None)
    assert config.opening_cash == 54872.15
    assert json.dumps(summary["opening_cash"]) == "54872.15"
    out = tmp_path / "cash13.yaml"
    write_cash13_config(out, config, summary["assumptions"])
    assert "opening_cash: 54872.15" in out.read_text(encoding="utf-8").splitlines()


def test_bas_accounts_that_net_to_nil_are_nil(tmp_path):
    # In binary float -39284.02 - 15588.13 + 54872.15 is -7.28e-12, which read as a refund.
    sheet = _csv(tmp_path, "Code,Account,Amount\n090,Bank,10\n820,GST,-39284.02\n825,PAYGI,-15588.13\n"
                           "826,PAYGW,54872.15\n", "bs.csv")
    config, summary = _lumbridge(balance_sheet=sheet, receivables=None, payables=None,
                                 bas_accounts=["820", "825", "826"])
    assert config.receipts == [] and config.disbursements == []
    assert json.dumps(summary["bas"]["amount"]) == "0.0"
    assert summary["assumptions"][5] == ("The balance of 820, 825, 826 is nil, so no BAS is paid or refunded for "
                                         "the quarter ending 2026-09-30.")


def test_every_total_is_the_exact_sum_of_its_cent_amounts(tmp_path):
    # Deterministic spread of cent amounts up to 1,000,000.00, signed for the balance sheet.
    def cents(seed):
        return [(seed * 7_919 + k * 104_729) * 2_654_435_761 % 100_000_000 + 1 for k in range(3)]

    for trial in range(60):
        bank, owed, bills, bas = cents(4 * trial), cents(4 * trial + 1), cents(4 * trial + 2), cents(4 * trial + 3)
        bas[0] = -bas[0]
        sheet = "Code,Account,Amount\n" + "".join(f"09{k},Bank {k},{c / 100}\n" for k, c in enumerate(bank)) + "".join(
            f"82{k},Tax {k},{-c / 100}\n" for k, c in enumerate(bas))
        aged = "Contact,Invoice,Due Date,Due\n"
        receivables = aged + "".join(f"A,{k},2026-10-0{k + 2},{c / 100}\n" for k, c in enumerate(owed))
        payables = aged + "".join(f"B,{k},2026-10-0{k + 2},{c / 100}\n" for k, c in enumerate(bills))
        config, summary = _lumbridge(
            balance_sheet=_csv(tmp_path, sheet, "bs.csv"), bank_accounts=["090", "091", "092"],
            receivables=_csv(tmp_path, receivables, "r.csv"), payables=_csv(tmp_path, payables, "p.csv"),
            bas_accounts=["820", "821", "822"])
        payable = sum(bas)
        expected = {
            "opening_cash": sum(bank),
            "receipts": sum(owed) + max(-payable, 0),
            "disbursements": sum(bills) + max(payable, 0),
            "bas": payable,
        }
        actual = {"opening_cash": summary["opening_cash"], "receipts": summary["receipts"]["total"],
                  "disbursements": summary["disbursements"]["total"], "bas": summary["bas"]["amount"]}
        for name, total in actual.items():
            assert Decimal(repr(total)) * 100 == expected[name], (trial, name, total)
        assert config.opening_cash == summary["opening_cash"]


@pytest.mark.parametrize("side,label", [("receivables", "receipts"), ("payables", "disbursements")])
def test_aged_totals_must_be_finite(tmp_path, side, label):
    aged = _csv(tmp_path, "Contact,Invoice,Due Date,Due\nA,1,2026-10-02,1e308\nB,2,2026-10-03,1e308\n")
    with pytest.raises(ValueError, match=f"{label} total must be finite"):
        _lumbridge(**{side: aged})


def test_bas_total_must_be_finite_outside_the_forecast(tmp_path):
    balance = _csv(tmp_path, "Code,Account,Amount\n090,Bank,10\n820,GST,-1e308\n826,PAYGW,-1e308\n", "bs.csv")
    with pytest.raises(ValueError, match="BAS balance must be finite"):
        _lumbridge(balance_sheet=balance, bas_accounts=["820", "826"], weeks=1)


def test_2_suppliers_may_share_a_bill_number(tmp_path):
    aged = _csv(tmp_path, "Supplier,Bill,Due Date,Due\nA,INV-0012,2026-10-02,5\nB,INV-0012,2026-10-09,6\n")
    assert [(line["contact"], line["number"]) for line in read_aged_export(aged)] == [
        ("A", "INV-0012"), ("B", "INV-0012")]


def test_a_line_due_on_window_start_is_week_1_and_not_overdue(tmp_path):
    aged = _csv(tmp_path, "Customer,Invoice,Due Date,Due\nA,1,2026-10-01,100\n")
    config, summary = _lumbridge(receivables=aged, payables=None, bas_accounts=None)
    assert _flows(config.receipts) == [("1 A (due 2026-10-01)", 100.0, 1, "once")]
    assert summary["assumptions"][3] == ("Of the 1 receivables: 1 received in full in the week due, 0 overdue "
                                         "(0.00) received in week 1 and 0 due after week 13 (0.00) left out.")


def test_a_control_character_in_a_name_leaves_the_yaml_readable(tmp_path):
    sheet = _csv(tmp_path, "Code,Account,Amount\n090,Bank\x07,10\n", "bs.csv")
    aged = _csv(tmp_path, "Customer,Invoice,Due Date,Due\nA\x07,1,2026-10-02,5\n")
    config, summary = _lumbridge(balance_sheet=sheet, bank_accounts=["Bank\x07"], receivables=aged,
                                 payables=None, bas_accounts=None)
    out = tmp_path / "cash13.yaml"
    write_cash13_config(out, config, summary["assumptions"])
    assert load_cash13_config(out) == config
    assert out.read_text(encoding="utf-8").splitlines()[1].startswith("# - Opening cash is the balance sheet total "
                                                                      "of Bank  as at")


def test_a_bas_due_on_a_weekend_rolls_to_the_next_business_day(tmp_path):
    # The December 2026 quarter is due 28 February 2027, a Sunday, and Monday 1 March is Labour Day (WA),
    # so it rolls to Tuesday 2 March: 60 days on, week 9.
    sheet = _csv(tmp_path, "Code,Account,Amount\n090,Bank,10\n820,GST,-300\n", "bs.csv")
    config, summary = _lumbridge(balance_sheet=sheet, window_start=date(2027, 1, 1), receivables=None,
                                 payables=None, bas_accounts=["820"])
    assert summary["bas"] == {"quarter_end": "2026-12-31", "due_date": "2027-03-02", "amount": 300.0, "week": 9}
    assert _flows(config.disbursements) == [("BAS quarter ending 2026-12-31", 300.0, 9, "once")]


def test_an_empty_aged_export_has_no_headings(tmp_path):
    with pytest.raises(ValueError, match="no 'contact' column"):
        read_aged_export(_csv(tmp_path, ""))


def test_the_written_config_loads_back_under_its_assumptions(tmp_path):
    config, summary = _lumbridge()
    out = tmp_path / "cash13.yaml"
    write_cash13_config(out, config, [*summary["assumptions"], "a name\nsplit: 2"])
    text = out.read_text(encoding="utf-8")
    header = text.splitlines()[: len(summary["assumptions"]) + 2]
    assert header[0] == "# Derived from accounting exports. Assumptions:"
    assert all(line.startswith("# - ") for line in header[1:])
    assert header[-1] == "# - a name split: 2"
    assert load_cash13_config(out) == config
    assert yaml.safe_load(text)["opening_cash"] == 30000
    with pytest.raises(FileExistsError):
        write_cash13_config(out, config, [])
    with pytest.raises(ValueError, match=r"\.yaml or \.yml"):
        write_cash13_config(tmp_path / "cash13.json", config, [])


def test_cli_writes_the_config_and_reports_its_assumptions(tmp_path, run_cli):
    out = tmp_path / "cash13.yaml"
    result = run_cli(
        "cash13-from-export", str(tmp_path), "--balance-sheet", str(DATA / "xero_bs.csv"),
        "--bank-account", "090", "--window-start", "2026-10-01", "--balance-sheet-date", "2026-09-30",
        "--receivables", str(DATA / "aged-receivables.csv"), "--payables", str(DATA / "aged-payables.csv"),
        "--bas-account", "820", "--bas-account", "826", "--out", str(out))
    assert result.returncode == 0, result.stderr
    data = json.loads(result.stdout)["data"]
    assert data["config_path"] == str(out.resolve())
    assert data["opening_cash"] == 30000
    assert data["bas"]["amount"] == 17600
    assert load_cash13_config(out) == _lumbridge(bas_accounts=["820", "826"])[0]
    again = run_cli("cash13-from-export", str(tmp_path), "--balance-sheet", str(DATA / "xero_bs.csv"),
                    "--bank-account", "090", "--window-start", "2026-10-01", "--balance-sheet-date", "2026-09-30",
                    "--out", str(out))
    assert again.returncode == 1
    assert json.loads(again.stdout)["error"]["type"] == "invalid_export"


def test_cli_refuses_a_date_that_is_not_iso(tmp_path, run_cli):
    result = run_cli("cash13-from-export", str(tmp_path), "--balance-sheet", "bs.csv", "--bank-account", "090",
                     "--window-start", "1/10/2026", "--out", "c.yaml")
    assert result.returncode == 2


def test_cli_refuses_a_window_start_with_no_day_before(tmp_path, run_cli):
    result = run_cli("cash13-from-export", str(tmp_path), "--balance-sheet", str(DATA / "xero_bs.csv"),
                     "--bank-account", "090", "--window-start", "0001-01-01", "--out", str(tmp_path / "c.yaml"))
    assert result.returncode == 1, result.stderr
    assert json.loads(result.stdout)["error"]["type"] == "invalid_export"


def _report(tmp_path, heading, title=None):
    """A fabricated balance sheet in the report layout, its amount column headed ``heading``.

    Its third title row is ``title``, by default "As at <heading>"; "" leaves the row out.
    """
    title = f"As at {heading}" if title is None else title
    return _csv(tmp_path, f"Balance Sheet\nFabricated Pty Ltd\n{title}\n\n,Account,{heading}\n\nAssets\n"
                ",Bank,\n,Business Bank Account (090),\"1,000.00\"\n,Total Bank,\"1,000.00\"\nLiabilities\n"
                ",GST (820),\"300.00\"\n,Total Liabilities,\"300.00\"\n", "bs.csv")


def _dated(tmp_path, heading, window_start, title=None, **overrides):
    return cash13_config_from_exports(**{
        "balance_sheet": _report(tmp_path, heading, title), "bank_accounts": ["090"], "window_start": window_start,
        "bas_accounts": ["820"]} | overrides)


@pytest.mark.parametrize("heading", ["30 Sep 2026", "30 Sept 2026", "30 September 2026"])
def test_a_report_dated_the_day_before_the_window_opens_at_its_printed_date(tmp_path, heading):
    config, summary = _dated(tmp_path, heading, START)
    assert config.opening_cash == 1000
    assert summary["assumptions"][0] == ("Opening cash is the balance sheet total of 090 as at 2026-09-30 (the date "
                                         "the export prints), the day before window_start.")
    assert summary["bas"] == {"quarter_end": "2026-09-30", "due_date": "2026-10-28", "amount": 300.0, "week": 4}
    # A supplied date that agrees with the printed one changes nothing.
    assert _dated(tmp_path, heading, START, balance_sheet_date=date(2026, 9, 30))[1] == summary


def test_a_report_dated_a_month_before_the_window_is_refused_naming_both_dates(tmp_path):
    # The defect: a 31 August balance sheet opened a 1 October window as "read as at 2026-09-30".
    with pytest.raises(ValueError, match="the balance sheet is as at 2026-08-31, but a window starting 2026-10-01 "
                                         "needs balances as at 2026-09-30"):
        _dated(tmp_path, "31 Aug 2026", START)


def test_a_printed_date_and_a_conflicting_supplied_date_are_refused(tmp_path):
    with pytest.raises(ValueError, match="balance_sheet_date 2026-09-29 conflicts with the balance sheet export, "
                                         "which is as at 2026-09-30"):
        _dated(tmp_path, "30 Sep 2026", START, balance_sheet_date=date(2026, 9, 29))


@pytest.mark.parametrize("heading", ["Sep 2026", "2026"])
def test_a_report_headed_by_a_period_rather_than_a_day_is_refused(tmp_path, heading):
    with pytest.raises(ValueError, match=f"headed '{heading}', a period rather than a day; export it as at 2026-09-30"):
        _dated(tmp_path, heading, START)


@pytest.mark.parametrize("heading", ["31 Sep 2026", "0 Sep 2026", "29 Feb 2026"])
def test_a_report_headed_by_an_impossible_day_is_refused_as_not_a_date(tmp_path, heading):
    with pytest.raises(ValueError, match=f"headed '{heading}', which is not a date$"):
        _dated(tmp_path, heading, START)


@pytest.mark.parametrize("title", ["As at 30 September 2026", "as at 30 Sep 2026"])
def test_a_title_row_that_agrees_with_the_column_heading_changes_nothing(tmp_path, title):
    assert _dated(tmp_path, "30 Sep 2026", START, title=title) == \
        _dated(tmp_path, "30 Sep 2026", START)


@pytest.mark.parametrize("title", ["", "As at June 2026", "As at 31 Sep 2026", "As at the end of September",
                                   "Balance date 31 August 2026"])
def test_a_title_row_without_an_as_at_day_leaves_the_column_heading_in_charge(tmp_path, title):
    assert _dated(tmp_path, "30 Sep 2026", START, title=title) == \
        _dated(tmp_path, "30 Sep 2026", START)


def test_a_title_row_day_under_a_month_heading_leaves_the_month_refused(tmp_path):
    with pytest.raises(ValueError, match="a period rather than a day"):
        _dated(tmp_path, "Sep 2026", START, title="As at 30 September 2026")


def test_a_title_row_day_that_differs_from_the_column_heading_is_refused_naming_both(tmp_path, run_cli, folder):
    message = r"title says as at 2026-08-31, but the column read is headed '30 Sep 2026' \(2026-09-30\)"
    with pytest.raises(ValueError, match=message):
        _dated(tmp_path, "30 Sep 2026", START, title="As at 31 August 2026")
    _report(folder, "30 Sep 2026", "As at 31 August 2026")
    out = folder / "c.yaml"
    result = run_cli("cash13-from-export", str(folder), "--balance-sheet", str(folder / "bs.csv"),
                     "--bank-account", "090", "--window-start", "2026-10-01", "--out", str(out))
    assert result.returncode == 1, result.stderr
    assert re.search(message, json.loads(result.stdout)["error"]["message"])
    assert not out.exists()
    mcp = _call(folder, "cash13_workbook", {"config": "c.yaml", "out": "c.xlsx", "export": {**EXPORT, "balance_sheet": "bs.csv"}})
    assert mcp["isError"] is True
    assert re.search(message, mcp["content"][0]["text"])
    assert not out.exists()
    assert not (folder / "c.xlsx").exists()


def test_an_undated_export_needs_the_supplied_date_and_takes_only_the_day_before_the_window(tmp_path):
    sheet = _csv(tmp_path, "Code,Account,Amount\n090,Bank,10\n", "bs.csv")
    with pytest.raises(ValueError, match="the balance sheet export prints no date; give balance_sheet_date"):
        cash13_config_from_exports(balance_sheet=sheet, bank_accounts=["090"], window_start=START)
    with pytest.raises(ValueError, match="the balance sheet is as at 2026-08-31, but a window starting 2026-10-01"):
        cash13_config_from_exports(balance_sheet=sheet, bank_accounts=["090"], window_start=START,
                                   balance_sheet_date=date(2026, 8, 31))


PRINTED = [date(2026, 6, 30), date(2026, 8, 31), date(2026, 9, 30), date(2026, 12, 31), date(2027, 2, 28)]


@pytest.mark.parametrize("printed", PRINTED)
@pytest.mark.parametrize("window_start", [day + timedelta(days=1) for day in PRINTED])
@pytest.mark.parametrize("layout", ["report", "flat"])
def test_every_date_in_the_opening_label_is_one_the_export_prints_or_the_caller_supplies(
        tmp_path, printed, window_start, layout):
    if layout == "report":
        arguments = {"balance_sheet": _report(tmp_path, f"{printed.day} {printed:%B %Y}")}
    else:
        arguments = {"balance_sheet": _csv(tmp_path, "Code,Account,Amount\n090,Bank,10\n", "bs.csv"),
                     "balance_sheet_date": printed}
    try:
        _, summary = cash13_config_from_exports(bank_accounts=["090"], window_start=window_start, **arguments)
    except ValueError as exc:
        assert printed != window_start - timedelta(days=1)
        assert printed.isoformat() in str(exc)
        return
    assert printed == window_start - timedelta(days=1)
    label = summary["assumptions"][0]
    assert re.findall(r"\d{4}-\d{2}-\d{2}", label) == [printed.isoformat()]
    assert ("the date the export prints" if layout == "report" else "supplied as balance_sheet_date") in label


def test_cli_refuses_a_balance_sheet_a_month_old_and_writes_nothing(tmp_path, run_cli):
    out = tmp_path / "cash13.yaml"
    result = run_cli("cash13-from-export", str(tmp_path), "--balance-sheet", str(_report(tmp_path, "31 Aug 2026")),
                     "--bank-account", "090", "--window-start", "2026-10-01", "--out", str(out))
    assert result.returncode == 1, result.stderr
    error = json.loads(result.stdout)["error"]
    assert error["type"] == "invalid_export"
    assert "as at 2026-08-31, but a window starting 2026-10-01" in error["message"]
    assert not out.exists()


def test_cli_takes_a_flat_balance_sheet_only_with_its_date(tmp_path, run_cli):
    out = tmp_path / "cash13.yaml"
    arguments = ["cash13-from-export", str(tmp_path), "--balance-sheet", str(DATA / "xero_bs.csv"),
                 "--bank-account", "090", "--window-start", "2026-10-01", "--out", str(out)]
    refused = run_cli(*arguments)
    assert refused.returncode == 1, refused.stderr
    assert "prints no date" in json.loads(refused.stdout)["error"]["message"]
    assert not out.exists()
    assert run_cli(*arguments, "--balance-sheet-date", "2026-09-30").returncode == 0
    assert "(supplied as balance_sheet_date; the export prints no date)" in out.read_text(encoding="utf-8")


@pytest.fixture
def folder(tmp_path):
    for name in ("xero_bs.csv", "aged-receivables.csv", "aged-payables.csv"):
        shutil.copy(DATA / name, tmp_path / name)
    return tmp_path


EXPORT = {"balance_sheet": "xero_bs.csv", "bank_accounts": ["090"], "window_start": "2026-10-01",
          "balance_sheet_date": "2026-09-30",
          "receivables": "aged-receivables.csv", "payables": "aged-payables.csv", "bas_accounts": ["820", "826"]}


def test_mcp_export_derives_the_config_then_builds_the_workbook(folder):
    result = _call(folder, "cash13_workbook", {"config": "derived/cash13.yaml", "out": "cash13.xlsx", "export": EXPORT})
    assert "isError" not in result
    data = result["structuredContent"]
    assert data["derived"]["opening_cash"] == 30000
    assert data["derived"]["receipts"] == {"count": 2, "total": 66000.0}
    # 30,000 + 66,000 - 13,200 - 17,600.
    assert data["closing_cash"] == 65200
    assert isinstance(load_cash13_config(folder / "derived/cash13.yaml"), Cash13Config)
    assert load_workbook(folder / "cash13.xlsx")["Forecast"].max_row == 14


def test_the_readme_examples_run_as_written(folder, run_cli, monkeypatch):
    readme = (Path(__file__).resolve().parents[1] / "README.md").read_text(encoding="utf-8")
    [block] = [block for block in re.findall(r"```json\n(.*?)```", readme, re.DOTALL) if '"export"' in block]
    data = _call(folder, "cash13_workbook", json.loads(block))["structuredContent"]
    assert data["closing_cash"] == 65200
    assert "(supplied as balance_sheet_date; the export prints no date)" in data["derived"]["assumptions"][0]
    assert load_cash13_config(folder / "cash13.yaml") == _lumbridge()[0]
    (folder / "cash13.yaml").unlink()
    [line] = [line for line in readme.splitlines() if line.startswith("uv run openfpa cash13-from-export")]
    # The CLI example names the files under the repository's example folder; the fixture copied them to `folder`.
    monkeypatch.chdir(folder)
    result = run_cli(*line.replace("examples/lumbridge-services/data/", "").split()[3:])
    assert result.returncode == 0, result.stdout
    assert json.loads(result.stdout)["data"]["opening_cash"] == 30000
    assert load_cash13_config(folder / "cash13.yaml") == _lumbridge()[0]


def test_mcp_export_takes_weeks_and_leaves_out_optional_files(folder):
    export = {"balance_sheet": "xero_bs.csv", "bank_accounts": ["090"], "window_start": "2026-10-01", "weeks": 4,
              "balance_sheet_date": "2026-09-30"}
    data = _call(folder, "cash13_workbook", {"config": "c.yaml", "out": "c.xlsx", "export": export})["structuredContent"]
    assert data["weeks"] == 4
    assert data["closing_cash"] == 30000


@pytest.mark.parametrize(
    ("export", "message"),
    [
        ([], "export must be an object"),
        ({**EXPORT, "bank_account": ["090"]}, "export has unknown keys: ['bank_account']"),
        ({**EXPORT, "window_start": "1/10/2026"}, "export.window_start must be a YYYY-MM-DD date"),
        ({**EXPORT, "window_start": 20261001}, "export.window_start must be a YYYY-MM-DD date"),
        ({**EXPORT, "weeks": True}, "export.weeks must be a whole number"),
        ({**EXPORT, "bank_accounts": []}, "export.bank_accounts must be a list"),
        ({**EXPORT, "bank_accounts": "090"}, "export.bank_accounts must be a list"),
        ({**EXPORT, "bas_accounts": [""]}, "export.bas_accounts must be a list"),
        ({**EXPORT, "balance_sheet": "../xero_bs.csv"}, "export.balance_sheet '../xero_bs.csv' leaves the server folder"),
        ({**EXPORT, "receivables": "/etc/passwd"}, "export.receivables must be relative"),
        ({**EXPORT, "payables": ""}, "export.payables must be a non-empty path"),
        ({**EXPORT, "bank_accounts": ["999"]}, "bank account '999' is not an account code or name"),
        ({**EXPORT, "balance_sheet_date": "30/09/2026"}, "export.balance_sheet_date must be a YYYY-MM-DD date"),
        ({key: value for key, value in EXPORT.items() if key != "balance_sheet_date"},
         "the balance sheet export prints no date"),
        ({**EXPORT, "balance_sheet_date": "2026-08-31"},
         "the balance sheet is as at 2026-08-31, but a window starting 2026-10-01 needs balances as at 2026-09-30"),
    ],
)
def test_mcp_export_refuses_bad_arguments_and_paths(folder, export, message):
    result = _call(folder, "cash13_workbook", {"config": "c.yaml", "out": "c.xlsx", "export": export})
    assert result["isError"] is True
    assert message in result["content"][0]["text"]
    assert not (folder / "c.yaml").exists()
    assert not (folder / "c.xlsx").exists()


@pytest.mark.parametrize("source", ["balance_sheet", "receivables", "payables"])
def test_mcp_out_never_overwrites_an_export_file(folder, source):
    shutil.copy(folder / EXPORT[source], folder / "source.xlsx")
    original = (folder / "source.xlsx").read_bytes()
    result = _call(folder, "cash13_workbook", {"config": "c.yaml", "out": "sub/../source.xlsx", "export": {**EXPORT, source: "source.xlsx"}})
    assert result["isError"] is True
    assert "out must not overwrite an export file" in result["content"][0]["text"]
    assert (folder / "source.xlsx").read_bytes() == original
    assert not (folder / "c.yaml").exists()


def test_mcp_export_never_replaces_an_existing_config(folder):
    (folder / "c.yaml").write_text("opening_cash: 1\n", encoding="utf-8")
    result = _call(folder, "cash13_workbook", {"config": "c.yaml", "out": "c.xlsx", "export": EXPORT})
    assert result["isError"] is True
    assert (folder / "c.yaml").read_text(encoding="utf-8") == "opening_cash: 1\n"
    assert not (folder / "c.xlsx").exists()
