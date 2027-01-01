import json
import os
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
    _PAID_RECEIPT_COLUMNS,
    _open_invoices_frame,
    _read_paid_history_csv,
    cash13_config_from_exports,
    read_aged_export,
    write_cash13_config,
)
from pyfpa.cash13.schemas import Cash13Config
from pyfpa.io.loaders import load_cash13_config
from tests.conftest import call_mcp_tool as _call

DATA = Path(__file__).resolve().parents[1] / "examples/lumbridge-services/data"
START = date(2026, 10, 1)


@pytest.mark.parametrize("tax", ["bas", "paygw"])
@pytest.mark.parametrize("weeks", [1, 13])
def test_opening_tax_balances_keep_residuals_and_reject_bank_aliases(tmp_path, tax, weeks):
    sheet = tmp_path / "balance.csv"
    sheet.write_text("Code,Account,Amount\n090,Bank,1e30\n090,Bank,50\n090,Bank,-1e30\n"
                     "820,A,-1e30\n821,B,-12.50\n822,C,1e30\n")
    args: dict[str, Any] = dict(balance_sheet=sheet, bank_accounts=["090"], window_start=START, weeks=weeks,
                                balance_sheet_date=date(2026, 9, 30), bas_cycle="monthly")
    if tax == "paygw":
        args["paygw_withholder"] = "medium"
    for keys in (["820", "821", "822"], ["822", "821", "820"]):
        args[f"{tax}_accounts"] = keys
        _, summary = cash13_config_from_exports(**args)
        assert summary["opening_cash"] == 50
        assert summary[tax]["amount"] == 12.5
        assert (summary[tax]["week"] is None) == (weeks == 1)
        assert summary["disbursements"]["total"] == (12.5 if weeks == 13 else 0)
    # A large bank and overdraft cancel. The alias must be rejected before
    # converting the selected bank alone to an overflowing tax amount.
    sheet.write_text("Code,Account,Amount\n090,Bank,1e308\n090,Bank,1e308\n091,OD,-1e308\n091,OD,-1e308\n")
    args["bank_accounts"] = ["090", "091"]
    args[f"{tax}_accounts"] = ["Bank"]
    with pytest.raises(ValueError, match=f"both bank_accounts and {tax}_accounts"):
        cash13_config_from_exports(**args)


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


def test_bad_quoting_is_reported_before_an_earlier_cell_error(tmp_path: Path) -> None:
    path = tmp_path / "aged.csv"
    path.write_text('Contact,Invoice,Due Date,Due\nA,1,bad,5\nB,2,2026-10-09,"6\n')
    with pytest.raises(ValueError, match="aged.csv line 3: unexpected end of data"):
        read_aged_export(path)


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


def test_tax_totals_must_be_finite_outside_the_forecast(tmp_path):
    balance = _csv(tmp_path, "Code,Account,Amount\n090,Bank,10\n820,GST,-1e308\n826,PAYGW,-1e308\n", "bs.csv")
    for cycle in ("quarterly", "monthly"):
        with pytest.raises(ValueError, match="BAS balance must be finite"):
            _lumbridge(balance_sheet=balance, bas_accounts=["820", "826"], bas_cycle=cycle, weeks=1)
    with pytest.raises(ValueError, match="PAYGW balance must be finite"):
        _lumbridge(balance_sheet=balance, bas_accounts=None, paygw_accounts=["820", "826"],
                   paygw_withholder="small", weeks=1)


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


def test_monthly_bas_due_dates_refunds_nil_and_december_agent(tmp_path):
    sheet = _csv(tmp_path, "Code,Account,Amount\n090,Bank,10000\n820,GST,-4000\n821,Refund,2000\n822,Nil,0\n", "bs.csv")
    # Regular month-end 2026-10-31 -> due 2026-11-23 (21 Nov 2026 is Sat -> Mon 23 Nov, week 4).
    config, summary = cash13_config_from_exports(
        balance_sheet=sheet,
        bank_accounts=["090"],
        window_start=date(2026, 11, 1),
        balance_sheet_date=date(2026, 10, 31),
        bas_accounts=["820"],
        bas_cycle="monthly",
    )
    assert _flows(config.disbursements) == [("BAS month ending 2026-10-31", 4000.0, 4, "once")]
    assert summary["bas"] == {"period_end": "2026-10-31", "due_date": "2026-11-23", "amount": 4000.0, "week": 4}
    assert any("monthly BAS for the month ending 2026-10-31, paid on its monthly due date 2026-11-23." in a for a in summary["assumptions"])

    # Monthly refund and nil, plus outside window (weeks=2).
    cfg_ref, sum_ref = cash13_config_from_exports(
        balance_sheet=sheet, bank_accounts=["090"], window_start=date(2026, 11, 1),
        balance_sheet_date=date(2026, 10, 31), bas_accounts=["821"], bas_cycle="monthly", weeks=2,
    )
    assert cfg_ref.receipts == [] and sum_ref["bas"]["week"] is None
    assert "after week 2, so it is left out." in sum_ref["assumptions"][-2]

    cfg_nil, sum_nil = cash13_config_from_exports(
        balance_sheet=sheet, bank_accounts=["090"], window_start=date(2026, 11, 1),
        balance_sheet_date=date(2026, 10, 31), bas_accounts=["822"], bas_cycle="monthly",
    )
    assert cfg_nil.disbursements == [] and "is nil, so no monthly BAS" in sum_nil["assumptions"][-2]

    # December agent date: 2026-12-31 -> nominal 2027-02-21 (Sun) -> effective 2027-02-22 (week 8 from 2027-01-01).
    cfg_dec, sum_dec = cash13_config_from_exports(
        balance_sheet=sheet,
        bank_accounts=["090"],
        window_start=date(2027, 1, 1),
        balance_sheet_date=date(2026, 12, 31),
        bas_accounts=["820"],
        bas_cycle="monthly",
        lodgment_channel="agent",
        december_agent_date=True,
    )
    assert sum_dec["bas"] == {"period_end": "2026-12-31", "due_date": "2027-02-22", "amount": 4000.0, "week": 8}
    assert "its December agent due date 2027-02-22." in sum_dec["assumptions"][-2]

    # Non-month-end refused; horizon beyond 2027-06-30 refused.
    with pytest.raises(ValueError, match="monthly BAS accounts need a balance sheet at a month end"):
        cash13_config_from_exports(
            balance_sheet=sheet, bank_accounts=["090"], window_start=date(2026, 11, 15),
            balance_sheet_date=date(2026, 11, 14), bas_accounts=["820"], bas_cycle="monthly",
        )
    with pytest.raises(ValueError, match="verified only to 2027-06-30"):
        cash13_config_from_exports(
            balance_sheet=sheet, bank_accounts=["090"], window_start=date(2027, 8, 1),
            balance_sheet_date=date(2027, 7, 31), bas_accounts=["820"], bas_cycle="monthly",
        )


def test_quarterly_bas_lodgment_channel_and_boolean_flag_validation(tmp_path):
    sheet = _csv(tmp_path, "Code,Account,Amount\n090,Bank,10000\n820,GST,-3000\n", "bs.csv")
    _, sum_online = cash13_config_from_exports(
        balance_sheet=sheet, bank_accounts=["090"], window_start=START, balance_sheet_date=date(2026, 9, 30),
        bas_accounts=["820"], lodgment_channel="online",
    )
    assert sum_online["bas"]["due_date"] == "2026-11-11"
    assert "its online lodgment due date 2026-11-11." in sum_online["assumptions"][-2]

    with pytest.raises(ValueError, match="december_agent_date must be a boolean"):
        cash13_config_from_exports(
            balance_sheet=sheet, bank_accounts=["090"], window_start=START, balance_sheet_date=date(2026, 9, 30),
            december_agent_date="yes",  # type: ignore[arg-type]
        )
    with pytest.raises(ValueError, match="deferred_bas_payer must be a boolean"):
        cash13_config_from_exports(
            balance_sheet=sheet, bank_accounts=["090"], window_start=START, balance_sheet_date=date(2026, 9, 30),
            deferred_bas_payer=1,  # type: ignore[arg-type]
        )


def test_opening_paygw_separation_and_disjoint_validation(tmp_path):
    sheet = _csv(
        tmp_path,
        "Code,Account,Amount\n090,Bank,50000\n820,GST,-12600\n826,PAYG Withholdings Payable,-5000\n827,PAYGW Nil,0\n828,PAYGW Credit,300\n",
        "bs.csv",
    )
    # Small withholder (not deferred): Q1 PAYGW due 21 Oct 2026 (week 3); quarterly BAS due 28 Oct 2026 (week 4).
    config, summary = cash13_config_from_exports(
        balance_sheet=sheet,
        bank_accounts=["090"],
        window_start=START,
        balance_sheet_date=date(2026, 9, 30),
        bas_accounts=["820"],
        paygw_accounts=["826"],
        paygw_withholder="small",
    )
    assert _flows(config.disbursements) == [
        ("BAS quarter ending 2026-09-30", 12600.0, 4, "once"),
        ("Opening PAYG withholding as at 2026-09-30 (due 2026-10-21)", 5000.0, 3, "once"),
    ]
    assert summary["paygw"] == {"as_at": "2026-09-30", "due_date": "2026-10-21", "amount": 5000.0, "week": 3}

    # Nil PAYGW, credit PAYGW (receipt), and outside-window PAYGW.
    _, sum_nil = cash13_config_from_exports(
        balance_sheet=sheet, bank_accounts=["090"], window_start=START, balance_sheet_date=date(2026, 9, 30),
        paygw_accounts=["827"], paygw_withholder="small",
    )
    assert "no opening PAYG withholding is paid or refunded" in sum_nil["assumptions"][-2]

    cfg_cr, sum_cr = cash13_config_from_exports(
        balance_sheet=sheet, bank_accounts=["090"], window_start=START, balance_sheet_date=date(2026, 9, 30),
        paygw_accounts=["828"], paygw_withholder="small",
    )
    assert _flows(cfg_cr.receipts) == [("Opening PAYG withholding as at 2026-09-30 (due 2026-10-21)", 300.0, 3, "once")]
    assert "refunded and banked" in sum_cr["assumptions"][-2]

    _, sum_out = cash13_config_from_exports(
        balance_sheet=sheet, bank_accounts=["090"], window_start=START, balance_sheet_date=date(2026, 9, 30),
        paygw_accounts=["826"], paygw_withholder="small", weeks=2,
    )
    assert sum_out["paygw"]["week"] is None and "after week 2, so it is left out." in sum_out["assumptions"][-2]

    # Missing withholder and overlapping account (by code vs name) refused.
    with pytest.raises(ValueError, match="paygw_accounts requires paygw_withholder"):
        cash13_config_from_exports(
            balance_sheet=sheet, bank_accounts=["090"], window_start=START, balance_sheet_date=date(2026, 9, 30),
            paygw_accounts=["826"],
        )
    with pytest.raises(ValueError, match="cannot appear in both bas_accounts and paygw_accounts"):
        cash13_config_from_exports(
            balance_sheet=sheet, bank_accounts=["090"], window_start=START, balance_sheet_date=date(2026, 9, 30),
            bas_accounts=["826"], paygw_accounts=["PAYG Withholdings Payable"], paygw_withholder="small",
        )


def test_open_invoices_need_an_issue_date():
    with pytest.raises(ValueError, match="invoice INV-1 needs an issue date"):
        _open_invoices_frame([{"contact": "A", "number": "INV-1", "due": START, "amount": 100.0}])


def test_read_aged_export_optional_and_required_invoice_date(tmp_path):
    good = _csv(tmp_path, "Contact,Invoice,Invoice Date,Due Date,Amount Due\nA,INV-1,01/09/2026,15/10/2026,100\n")
    rows: list[dict[str, Any]] = read_aged_export(good, require_invoice_date=True)
    assert rows == [
        {"contact": "A", "number": "INV-1", "due": date(2026, 10, 15), "amount": 100.0, "issued": date(2026, 9, 1)}
    ]
    no_inv_date = _csv(tmp_path, "Contact,Invoice,Due Date,Amount Due\nA,INV-1,15/10/2026,100\n")
    with pytest.raises(ValueError, match="has no 'invoice date' column"):
        read_aged_export(no_inv_date, require_invoice_date=True)
    dup_inv_date = _csv(tmp_path, "Contact,Invoice,Invoice Date,Issue Date,Due Date,Amount Due\nA,INV-1,2026-09-01,2026-09-01,2026-10-15,100\n")
    with pytest.raises(ValueError, match="has 2 'invoice date' columns"):
        read_aged_export(dup_inv_date)
    bad_order = _csv(tmp_path, "Contact,Invoice,Invoice Date,Due Date,Amount Due\nA,INV-1,2026-10-20,2026-10-15,100\n")
    with pytest.raises(ValueError, match="due date 2026-10-15 precedes invoice date 2026-10-20"):
        read_aged_export(bad_order)


def _write_paid_history(tmp_path: Path, *, include_due_on: bool = True) -> tuple[Path, Path]:
    inv_rows = ["invoice,customer,issued_on,due_on,amount" if include_due_on else "invoice,customer,issued_on,amount"]
    rec_rows = ["invoice,received_on,amount"]
    for i, late in enumerate([2, 4, 6, 8, 10, 12]):
        issued = date(2026, 3, 1) + timedelta(days=7 * i)
        due = issued + timedelta(days=14)
        cleared = due + timedelta(days=late)
        if include_due_on:
            inv_rows.append(f"P-V-{i},Varrock,{issued.isoformat()},{due.isoformat()},1000.00")
        else:
            inv_rows.append(f"P-V-{i},Varrock,{issued.isoformat()},1000.00")
        rec_rows.append(f"P-V-{i},{cleared.isoformat()},1000.00")
    # Leave Falador with no own history; pooled has 6 observations >= 2, so an invoice overdue by 20 days triggers fallback.
    inv_path = tmp_path / "paid_invoices.csv"
    rec_path = tmp_path / "paid_receipts.csv"
    inv_path.write_text("\n".join(inv_rows) + "\n\n", encoding="utf-8")
    rec_path.write_text("\n".join(rec_rows) + "\n", encoding="utf-8")
    return inv_path, rec_path


def test_fallback_total_must_be_finite(tmp_path):
    paid_inv, paid_rec = _write_paid_history(tmp_path)
    aged = _csv(tmp_path, "Contact,Invoice Number,Invoice Date,Due Date,Amount Due\n"
                "A,1,2026-08-01,2026-09-01,1e308\nB,2,2026-08-01,2026-09-01,1e308\n")
    with pytest.raises(ValueError, match="fallback receipts total must be finite"):
        _lumbridge(receivables=aged, paid_invoices=paid_inv, paid_receipts=paid_rec)


def test_paid_history_receivables_prediction_and_validation(tmp_path):
    paid_inv, paid_rec = _write_paid_history(tmp_path)
    aged = _csv(
        tmp_path,
        "Contact,Invoice Number,Invoice Date,Due Date,Amount Due\n"
        "Varrock,OPEN-V,2026-09-20,2026-10-04,4000\n"  # Varrock median +6 days -> 2026-10-10 (week 2)
        "Falador,OPEN-F,2026-08-01,2026-09-01,2500\n",  # Overdue 30 days > max(12) -> fallback week 1
        "aged-rec.csv",
    )
    config, summary = _lumbridge(receivables=aged, payables=None, bas_accounts=None, paid_invoices=paid_inv, paid_receipts=paid_rec)
    assert [(f.amount, f.start_week) for f in config.receipts] == [(4000.0, 2), (2500.0, 1)]
    pred = summary["receivables_prediction"]
    assert pred["mode"] == "days_late"
    assert pred["customer_predicted_count"] == 1
    assert pred["fallback_receipt_count"] == 1
    assert pred["fallback_receipt_amount"] == 2500.0
    assert pred["fallback_reason"] == "insufficient_conditional_history"
    assert any("Receivables fallback assumption (insufficient_conditional_history)" in a for a in summary["assumptions"])

    # Zero-fallback case: only Varrock open invoice.
    aged_no_fb = _csv(tmp_path, "Contact,Invoice Number,Invoice Date,Due Date,Amount Due\nVarrock,OPEN-V,2026-09-20,2026-10-04,4000\n", "aged-ok.csv")
    _, sum_ok = _lumbridge(receivables=aged_no_fb, payables=None, bas_accounts=None, paid_invoices=paid_inv, paid_receipts=paid_rec)
    assert sum_ok["receivables_prediction"]["fallback_receipt_count"] == 0
    assert sum_ok["receivables_prediction"]["fallback_reason"] is None

    # Validation errors for paid_invoices / paid_receipts wiring and CSV parsing.
    with pytest.raises(ValueError, match="must be supplied together"):
        _lumbridge(paid_invoices=paid_inv)
    with pytest.raises(ValueError, match="require a receivables export"):
        _lumbridge(receivables=None, paid_invoices=paid_inv, paid_receipts=paid_rec)
    no_due_inv, _ = _write_paid_history(tmp_path, include_due_on=False)
    with pytest.raises(ValueError, match="paid_invoices needs a due_on column"):
        _lumbridge(receivables=aged_no_fb, paid_invoices=no_due_inv, paid_receipts=paid_rec)
    empty_csv = _csv(tmp_path, "", "empty.csv")
    with pytest.raises(ValueError, match="empty.csv is empty"):
        _lumbridge(receivables=aged_no_fb, paid_invoices=empty_csv, paid_receipts=paid_rec)
    bad_width = _csv(tmp_path, "invoice,customer,issued_on,due_on,amount\n1,A,2026-09-01\n", "width.csv")
    with pytest.raises(ValueError, match="3 fields under 5 headings"):
        _lumbridge(receivables=aged_no_fb, paid_invoices=bad_width, paid_receipts=paid_rec)
    stray_quote = _csv(tmp_path, 'invoice,customer,issued_on,due_on,amount\n1,"A,2026-09-01,2026-09-15,10\n', "quote.csv")
    with pytest.raises(ValueError, match="quote.csv line 2"):
        _lumbridge(receivables=aged_no_fb, paid_invoices=stray_quote, paid_receipts=paid_rec)


def test_payroll_and_loans_integration_and_dynamic_not_derived_assumptions(tmp_path):
    payroll_yaml = tmp_path / "payroll.yaml"
    payroll_yaml.write_text(
        "- name: Staff\n  net_wages: 5000\n  super_guarantee: 600\n  payg_withholding: 1200\n"
        "  cadence: monthly\n  first_payday: '2026-10-15'\n",
        encoding="utf-8",
    )
    loans_yaml = tmp_path / "loans.yaml"
    loans_yaml.write_text(
        "- name: Equip\n  amount: 1000\n  recurrence: monthly\n  first_payment_date: '2026-10-20'\n",
        encoding="utf-8",
    )
    # Payroll only
    _, sum_p = _lumbridge(receivables=None, payables=None, bas_accounts=None, payroll=payroll_yaml, paygw_withholder="medium")
    assert sum_p["assumptions"][-1].startswith("Loan repayments and other unscheduled recurring costs are not derived")
    assert sum_p["payroll"]["schedules"] == 1
    # Loans only
    _, sum_l = _lumbridge(receivables=None, payables=None, bas_accounts=None, loans=loans_yaml)
    assert sum_l["assumptions"][-1].startswith("Payroll, super guarantee and other unscheduled recurring costs are not derived")
    assert sum_l["loans"]["count"] == 3
    # Both payroll (in-memory) and loans (in-memory)
    _, sum_both = _lumbridge(
        receivables=None,
        payables=None,
        bas_accounts=None,
        payroll=[{"name": "Staff", "net_wages": 5000, "super_guarantee": 600, "cadence": "monthly", "first_payday": "2026-10-15"}],
        loans=[{"name": "Equip", "amount": 1000, "recurrence": "monthly", "first_payment_date": "2026-10-20"}],
    )
    assert sum_both["assumptions"][-1].startswith("Other unscheduled recurring costs")


def test_the_costs_that_are_not_derived_reach_the_briefing_and_the_workbook(tmp_path, run_cli):
    missing = (
        "Payroll, super guarantee and other recurring costs are not derived: these exports do not date them, so add "
        "them to the config before relying on the forecast."
    )
    (tmp_path / "balance.csv").write_text("Code,Account,Amount\n090,Bank,5000\n", encoding="utf-8")
    derived = run_cli(
        "cash13-from-export", str(tmp_path), "--balance-sheet", str(tmp_path / "balance.csv"), "--bank-account", "090",
        "--window-start", "2026-10-01", "--balance-sheet-date", "2026-09-30", "--out", str(tmp_path / "cash.yaml"))
    assert json.loads(derived.stdout)["data"]["assumptions"][-1] == missing
    config = ("--config", str(tmp_path / "cash.yaml"))
    assert run_cli("cash13", str(tmp_path), *config, "--out", str(tmp_path / "a.xlsx")).returncode == 0
    note = f"When derived from exports as at 2026-09-30: {missing}"
    assert [row[0] for row in load_workbook(tmp_path / "a.xlsx")["Notes"].values] == ["note", note]
    assert run_cli("cash13-briefing", str(tmp_path), *config, "--out", str(tmp_path / "a.html")).returncode == 0
    assert f"<li>{note}</li>" in (tmp_path / "a.html").read_text(encoding="utf-8")


def test_aged_listings_that_agree_with_the_ledger_say_so():
    config, summary = _lumbridge(receivables_accounts=["620"], payables_accounts=["Accounts Payable"])
    assert summary["assumptions"][-3:-1] == [
        "The aged receivables total 66000.00, which agrees with the balance of 620 as at 2026-09-30.",
        "The aged payables total 13200.00, which agrees with the balance of Accounts Payable as at 2026-09-30.",
    ]
    assert len(config.notes) == 1


@pytest.mark.parametrize(("ledger", "found"), [
    ("66250", "66250.00. The listing is 250.00 lower"),
    ("65750", "65750.00. The listing is 250.00 higher"),
])
def test_an_aged_listing_gap_reaches_the_briefing_and_the_workbook(tmp_path, run_cli, ledger, found):
    sheet = _csv(tmp_path, f"Code,Account,Amount\n090,Bank,30000\n620,Debtors,{ledger}\n", "bs.csv")
    config = tmp_path / "cash.yaml"
    derived = run_cli(
        "cash13-from-export", str(tmp_path), "--balance-sheet", str(sheet), "--bank-account", "090",
        "--window-start", "2026-10-01", "--balance-sheet-date", "2026-09-30", "--receivables",
        str(DATA / "aged-receivables.csv"), "--receivables-account", "620", "--out", str(config))
    assert derived.returncode == 0, derived.stdout
    gap = (f"The aged receivables total 66000.00, but the balance of 620 as at 2026-09-30 is {found}: find the "
           "difference before relying on the forecast.")
    assert gap in json.loads(derived.stdout)["data"]["assumptions"]
    for command, name in (("cash13", "a.xlsx"), ("cash13-briefing", "a.html")):
        result = run_cli(command, str(tmp_path), "--config", str(config), "--out", str(tmp_path / name))
        assert result.returncode == 0, result.stdout
    assert load_workbook(tmp_path / "a.xlsx")["Notes"]["A2"].value == gap
    assert f"<li>{gap}</li>" in (tmp_path / "a.html").read_text(encoding="utf-8")


def test_control_accounts_need_a_listing_and_a_ledger_row(folder, tmp_path, run_cli):
    config, summary = _lumbridge()
    assert summary["assumptions"][-3:-1] == [
        f"The aged {kind} were not compared with the ledger, because no {kind} control account was named."
        for kind in ("receivables", "payables")
    ]
    assert len(config.notes) == 1
    with pytest.raises(ValueError, match="payables_accounts needs an aged payables export to compare"):
        _lumbridge(payables=None, payables_accounts=["800"])
    with pytest.raises(ValueError, match="receivables_accounts cannot contain an empty or blank"):
        _lumbridge(receivables_accounts=[""])
    with pytest.raises(ValueError, match="payables_accounts cannot contain an empty or blank"):
        _lumbridge(payables_accounts=["   "])
    with pytest.raises(ValueError, match="receivables account '999' is not an account code or name"):
        _lumbridge(receivables_accounts=["999"])
    export = EXPORT | {"receivables_accounts": ["620"], "payables_accounts": ["710"]}
    data = _call(folder, "cash13_workbook", {"config": "c.yaml", "out": "c.xlsx", "export": export})["structuredContent"]
    assert data["notes"][0].startswith("The aged payables total 13200.00, but the balance of 710 as at 2026-09-30 is "
                                       "-12000.00. The listing is 25200.00 higher")
    sheet = _csv(tmp_path, "Code,Account,Amount\n090,Bank,30000\n800,Creditors,0\n", "bs.csv")
    pay_cli = run_cli(
        "cash13-from-export", str(tmp_path), "--balance-sheet", str(sheet), "--bank-account", "090",
        "--window-start", "2026-10-01", "--balance-sheet-date", "2026-09-30",
        "--payables", str(DATA / "aged-payables.csv"), "--payables-account", "800",
        "--out", str(tmp_path / "pay.yaml"),
    )
    assert pay_cli.returncode == 0, pay_cli.stdout
    pay_assumptions = json.loads(pay_cli.stdout)["data"]["assumptions"]
    assert ("The aged payables total 13200.00, but the balance of 800 as at 2026-09-30 is 0.00. "
            "The listing is 13200.00 higher: find the difference before relying on the forecast.") in pay_assumptions
    bad_cli = run_cli(
        "cash13-from-export", str(tmp_path), "--balance-sheet", str(sheet), "--bank-account", "090",
        "--window-start", "2026-10-01", "--balance-sheet-date", "2026-09-30",
        "--payables", str(DATA / "aged-payables.csv"), "--payables-account", "",
        "--out", str(tmp_path / "bad.yaml"),
    )
    assert bad_cli.returncode == 1
    assert "payables_accounts cannot contain an empty or blank" in bad_cli.stdout


def test_aged_tie_out_report_layout_rounding_and_single_read(tmp_path, monkeypatch):
    from pyfpa.cash13 import exports as exports_mod

    report = _csv(
        tmp_path,
        "Balance Sheet\nFabricated Pty Ltd\nAs at 30 September 2026\n\n,Account,30 Sep 2026\n\nAssets\n"
        ",Bank,\n,Business Bank Account (090),\"1,000.00\"\n,Total Bank,\"1,000.00\"\nLiabilities\n"
        ",Accounts Payable (800),\"450.00\"\n,Total Liabilities,\"450.00\"\n",
        "report.csv",
    )
    ap = _csv(tmp_path, "Supplier,Bill,Due Date,Due\nS,1,2026-10-05,700.00\n", "ap.csv")
    calls: list[Path] = []
    real_reader = exports_mod._export_rows

    def counting_reader(path: Path) -> list[tuple[int, list[str]]]:
        calls.append(path)
        return real_reader(path)

    monkeypatch.setattr(exports_mod, "_export_rows", counting_reader)
    config, summary = cash13_config_from_exports(
        balance_sheet=report, bank_accounts=["090"], window_start=START,
        payables=ap, payables_accounts=["800"],
    )
    assert calls == [ap]
    assert config.notes[0] == (
        "The aged payables total 700.00, but the balance of 800 as at 2026-09-30 is 450.00. "
        "The listing is 250.00 higher: find the difference before relying on the forecast."
    )
    assert summary["assumptions"][-2] == config.notes[0]

    for listed, ledger, agrees, expected in (
        ("100.004", "99.996", True, "The aged receivables total 100.00, which agrees with the balance of 620 as at 2026-09-30."),
        ("100.015", "100.01", False, "The aged receivables total 100.02, but the balance of 620 as at 2026-09-30 is 100.01. The listing is 0.01 higher: find the difference before relying on the forecast."),
    ):
        sheet = _csv(tmp_path, f"Code,Account,Amount\n090,Bank,1000\n620,Debtors,{ledger}\n", "bs_r.csv")
        ar = _csv(tmp_path, f"Customer,Invoice,Due Date,Due\nA,1,2026-10-05,{listed}\n", "ar_r.csv")
        calls.clear()
        cfg, sum_ = cash13_config_from_exports(
            balance_sheet=sheet, bank_accounts=["090"], window_start=START,
            balance_sheet_date=date(2026, 9, 30), receivables=ar, receivables_accounts=["620"],
        )
        assert calls == [ar]
        assert sum_["assumptions"][-2] == expected
        assert (len(cfg.notes) == 1) is agrees

    paid_inv, paid_rec = _write_paid_history(tmp_path)
    calls.clear()
    cfg_h, _ = cash13_config_from_exports(
        balance_sheet=DATA / "xero_bs.csv", bank_accounts=["090"], window_start=START,
        balance_sheet_date=date(2026, 9, 30), receivables=DATA / "aged-receivables.csv",
        paid_invoices=paid_inv, paid_receipts=paid_rec, receivables_accounts=["620"],
    )
    assert calls == [DATA / "aged-receivables.csv", paid_inv, paid_rec]
    assert len(cfg_h.notes) == 1


def test_cli_cash13_from_export_with_new_flags_and_bad_yaml(tmp_path, run_cli):
    payroll_yaml = tmp_path / "payroll.yaml"
    payroll_yaml.write_text(
        "- name: Staff\n  net_wages: 5000\n  super_guarantee: 600\n  cadence: monthly\n  first_payday: '2026-10-15'\n",
        encoding="utf-8",
    )
    loans_yaml = tmp_path / "loans.yaml"
    loans_yaml.write_text(
        "- name: LoanA\n  amount: 1000\n  recurrence: monthly\n  first_payment_date: '2026-10-20'\n",
        encoding="utf-8",
    )
    paid_inv, paid_rec = _write_paid_history(tmp_path)
    out = tmp_path / "out.yaml"
    res = run_cli(
        "cash13-from-export", str(tmp_path),
        "--balance-sheet", str(DATA / "xero_bs.csv"),
        "--bank-account", "090",
        "--window-start", "2026-10-01",
        "--balance-sheet-date", "2026-09-30",
        "--receivables", str(DATA / "aged-receivables.csv"),
        "--paid-invoices", str(paid_inv),
        "--paid-receipts", str(paid_rec),
        "--bas-account", "820",
        "--paygw-account", "826",
        "--paygw-withholder", "small",
        "--payroll", str(payroll_yaml),
        "--loans", str(loans_yaml),
        "--out", str(out),
    )
    assert res.returncode == 0, res.stdout
    payload = json.loads(res.stdout)["data"]
    assert payload["paygw"]["due_date"] == "2026-10-21"
    assert payload["payroll"]["schedules"] == 1
    assert payload["loans"]["schedules"] == 1
    assert payload["receivables_prediction"]["mode"] == "days_late"

    bad_yaml = tmp_path / "bad.yaml"
    bad_yaml.write_text(": [unclosed\n", encoding="utf-8")
    fail = run_cli(
        "cash13-from-export", str(tmp_path),
        "--balance-sheet", str(DATA / "xero_bs.csv"),
        "--bank-account", "090",
        "--window-start", "2026-10-01",
        "--balance-sheet-date", "2026-09-30",
        "--payroll", str(bad_yaml),
        "--out", str(tmp_path / "out2.yaml"),
    )
    assert fail.returncode == 1


def test_mcp_export_new_features_validation_and_overwrite_protection(folder):
    paid_inv, paid_rec = _write_paid_history(folder)
    export = {
        **EXPORT,
        "bas_accounts": ["820"],
        "paygw_accounts": ["826"],
        "paygw_withholder": "small",
        "paid_invoices": paid_inv.name,
        "paid_receipts": paid_rec.name,
        "payroll": [
            {
                "name": "Staff",
                "net_wages": 2000,
                "super_guarantee": 240,
                "payg_withholding": 500,
                "cadence": "monthly",
                "first_payday": "2026-10-15",
            }
        ],
        "loans": [
            {
                "name": "Equip",
                "amount": 500,
                "recurrence": "monthly",
                "first_payment_date": "2026-10-20",
            }
        ],
    }
    res = _call(folder, "cash13_workbook", {"config": "w18.yaml", "out": "w18.xlsx", "export": export})
    assert "isError" not in res
    derived = res["structuredContent"]["derived"]
    assert derived["paygw"]["due_date"] == "2026-10-21"
    assert derived["payroll"]["schedules"] == 1
    assert derived["loans"]["count"] == 3
    assert derived["receivables_prediction"]["mode"] == "days_late"

    # Bad boolean / non-list schedule types rejected cleanly.
    for bad_field, expected_msg in (
        ({"december_agent_date": "yes"}, "export.december_agent_date must be a boolean"),
        ({"deferred_bas_payer": 1}, "export.deferred_bas_payer must be a boolean"),
        ({"payroll": {}}, "export.payroll must be a list of schedule objects"),
        ({"loans": "loans.yaml"}, "export.loans must be a list of schedule objects"),
    ):
        err = _call(folder, "cash13_workbook", {"config": "bad.yaml", "out": "bad.xlsx", "export": {**EXPORT, **bad_field}})
        assert err["isError"] is True
        assert expected_msg in err["content"][0]["text"]

    # Output overwrite protection covers paid_invoices and paid_receipts.
    for source_key, source_file in (("paid_invoices", paid_inv), ("paid_receipts", paid_rec)):
        target = folder / f"{source_key}.xlsx"
        shutil.copy(source_file, target)
        other = paid_rec.name if source_key == "paid_invoices" else paid_inv.name
        other_key = "paid_receipts" if source_key == "paid_invoices" else "paid_invoices"
        err = _call(
            folder,
            "cash13_workbook",
            {
                "config": "ow.yaml",
                "out": target.name,
                "export": {**EXPORT, source_key: target.name, other_key: other},
            },
        )
        assert err["isError"] is True
        assert "out must not overwrite an export file" in err["content"][0]["text"]


def test_monthly_bas_with_deferred_bas_payer_refused_across_api_cli_and_mcp(folder, run_cli):
    sheet = folder / "xero_bs.csv"
    with pytest.raises(ValueError, match="deferred_bas_payer cannot be True with a monthly BAS cycle"):
        cash13_config_from_exports(
            balance_sheet=sheet,
            bank_accounts=["090"],
            window_start=date(2026, 11, 1),
            balance_sheet_date=date(2026, 10, 31),
            bas_cycle="monthly",
            deferred_bas_payer=True,
        )
    cli_res = run_cli(
        "cash13-from-export", str(folder),
        "--balance-sheet", str(sheet),
        "--bank-account", "090",
        "--window-start", "2026-11-01",
        "--balance-sheet-date", "2026-10-31",
        "--bas-cycle", "monthly",
        "--deferred-bas-payer",
        "--out", str(folder / "bad-monthly.yaml"),
    )
    assert cli_res.returncode == 1
    assert "deferred_bas_payer cannot be True with a monthly BAS cycle" in json.loads(cli_res.stdout)["error"]["message"]

    mcp_res = _call(
        folder,
        "cash13_workbook",
        {
            "config": "bad-monthly.yaml",
            "out": "bad-monthly.xlsx",
            "export": {
                **EXPORT,
                "window_start": "2026-11-01",
                "balance_sheet_date": "2026-10-31",
                "bas_cycle": "monthly",
                "deferred_bas_payer": True,
            },
        },
    )
    assert mcp_res["isError"] is True
    assert "deferred_bas_payer cannot be True with a monthly BAS cycle" in mcp_res["content"][0]["text"]


def test_opening_paygw_discloses_no_arrears_and_no_bas_assumption_reflects_paygw(tmp_path):
    sheet = _csv(tmp_path, "Code,Account,Amount\n090,Bank,20000\n826,PAYGW,-4500\n", "bs.csv")
    # Balance sheet dated 2026-10-31 (after September's 21 Oct due date); medium withholder assigns 23 Nov due date
    # and explicitly discloses that no prior-period arrears are modelled separately.
    _, summary = cash13_config_from_exports(
        balance_sheet=sheet,
        bank_accounts=["090"],
        window_start=date(2026, 11, 1),
        balance_sheet_date=date(2026, 10, 31),
        paygw_accounts=["826"],
        paygw_withholder="medium",
    )
    assert summary["paygw"]["due_date"] == "2026-11-23"
    assert any("no prior-period arrears" in a for a in summary["assumptions"])
    assert "No BAS accounts were named, so the config holds no opening BAS payment." in summary["assumptions"]
    assert "No BAS accounts were named, so the config holds no GST or PAYG payment." not in summary["assumptions"]

    # Payroll PAYGW without bas_accounts also avoids claiming no PAYG payment exists.
    _, sum_pr = cash13_config_from_exports(
        balance_sheet=sheet,
        bank_accounts=["090"],
        window_start=date(2026, 10, 1),
        balance_sheet_date=date(2026, 9, 30),
        paygw_withholder="medium",
        payroll=[{
            "name": "Staff", "net_wages": 1000, "super_guarantee": 120, "payg_withholding": 300,
            "cadence": "monthly", "first_payday": "2026-10-15",
        }],
    )
    assert "No BAS accounts were named, so the config holds no opening BAS payment." in sum_pr["assumptions"]


def test_legacy_aged_export_allows_blank_optional_invoice_date(tmp_path):
    aged = _csv(
        tmp_path,
        "Contact,Invoice,Invoice Date,Due Date,Amount Due\n"
        "Alpha,INV-1,,2026-10-14,1000\n"
        "Beta,INV-2,2026-09-25,2026-10-21,2000\n",
        "legacy-blank-inv-date.csv",
    )
    rows = read_aged_export(aged)
    assert rows == [
        {"contact": "Alpha", "number": "INV-1", "due": date(2026, 10, 14), "amount": 1000.0},
        {"contact": "Beta", "number": "INV-2", "due": date(2026, 10, 21), "amount": 2000.0, "issued": date(2026, 9, 25)},
    ]
    config, _ = _lumbridge(receivables=aged, payables=None, bas_accounts=None)
    assert len(config.receipts) == 2
    with pytest.raises(ValueError, match="no invoice date"):
        read_aged_export(aged, require_invoice_date=True)


def test_overdue_loan_and_pre_window_super_reconciliation_with_aged_payables(tmp_path):
    payables = _csv(
        tmp_path,
        "Supplier,Bill,Due Date,Amount Due\n"
        "Lender,LOAN-SEP,2026-09-15,1500\n",
        "payables.csv",
    )
    config, summary = _lumbridge(
        receivables=None,
        payables=payables,
        bas_accounts=None,
        loans=[{"name": "Term loan", "amount": 1500, "recurrence": "monthly", "first_payment_date": "2026-09-15"}],
        payroll=[{
            "name": "Weekly staff", "net_wages": 5000, "super_guarantee": 600,
            "cadence": "weekly", "first_payday": "2026-09-25", "end_date": "2026-10-02",
        }],
    )
    names = [flow.name for flow in config.disbursements]
    assert "LOAN-SEP Lender (due 2026-09-15)" in names
    assert "Term loan (2026-10-15)" in names
    assert any("payday 2026-09-25" in name for name in names)
    assert any("exclude only future scheduled loan instalments from aged payables" in a for a in summary["assumptions"])
    assert any("pre-window scheduled super contributions landing in the forecast window should not also appear in aged payables" in a for a in summary["assumptions"])


def test_mcp_hard_link_output_alias_cannot_overwrite_export_file(folder):
    source = folder / "xero_bs.csv"
    original = source.read_bytes()
    alias = folder / "hardlink-alias.xlsx"
    try:
        os.link(source, alias)
    except OSError:
        pytest.skip("host filesystem does not allow hard links")
    err = _call(folder, "cash13_workbook", {"config": "hl.yaml", "out": alias.name, "export": EXPORT})
    assert err["isError"] is True
    assert "out must not overwrite an export file" in err["content"][0]["text"]
    assert source.read_bytes() == original
    assert not (folder / "hl.yaml").exists()


def _write_cutoff_csvs(
    directory: Path,
    sixth_receipts: list[tuple[str, float]] | None,
    sixth_due: date = date(2026, 10, 13),
    tag: str = "case",
) -> tuple[Path, Path, Path]:
    aged = _csv(
        directory,
        "Contact,Invoice Number,Invoice Date,Due Date,Amount Due\n"
        "Draynor,OPEN-D,2026-10-01,2026-10-31,5000\n",
        f"aged-{tag}.csv",
    )
    inv_rows = ["invoice,customer,issued_on,due_on,amount"]
    rec_rows = ["invoice,received_on,amount"]
    for i in range(5):
        issued = date(2026, 6, 1) + timedelta(days=14 * i)
        due = issued + timedelta(days=14)
        cleared = due + timedelta(days=21)
        inv_rows.append(f"D-{i + 1},Draynor,{issued.isoformat()},{due.isoformat()},1000.00")
        rec_rows.append(f"D-{i + 1},{cleared.isoformat()},1000.00")
    if sixth_receipts is not None:
        sixth_issued = sixth_due - timedelta(days=14)
        inv_rows.append(f"D-6,Draynor,{sixth_issued.isoformat()},{sixth_due.isoformat()},1000.00")
        for received_on, amount in sixth_receipts:
            rec_rows.append(f"D-6,{received_on},{amount:.2f}")
    inv_path = _csv(directory, "\n".join(inv_rows) + "\n", f"paid-inv-{tag}.csv")
    rec_path = _csv(directory, "\n".join(rec_rows) + "\n", f"paid-rec-{tag}.csv")
    return aged, inv_path, rec_path


def test_paid_history_cutoff_across_csv_exports_cli_and_mcp(folder, run_cli):
    start = date(2026, 11, 2)
    bs_date = date(2026, 11, 1)

    # 1. Post-cutoff 6th clearance (2026-11-03): excluded, forecast stays week 1.
    aged_after, inv_after, rec_after = _write_cutoff_csvs(folder, [("2026-11-03", 1000.0)], date(2026, 10, 13), "after")
    cfg_after, sum_after = _lumbridge(
        window_start=start,
        balance_sheet_date=bs_date,
        receivables=aged_after,
        payables=None,
        bas_accounts=None,
        paid_invoices=inv_after,
        paid_receipts=rec_after,
    )
    assert [(f.amount, f.start_week) for f in cfg_after.receipts] == [(5000.0, 1)]
    pred_after = sum_after["receivables_prediction"]
    assert pred_after["paid_history_cutoff"] == "2026-11-01"
    assert pred_after["eligible_paid_count"] == 5
    assert pred_after["excluded_future_clearances"] == 1
    assert pred_after["fallback_receipt_count"] == 1
    assert any(
        "Paid-history cutoff (2026-11-01): 1 paid invoice(s) fully cleared after 2026-11-01" in a
        for a in sum_after["assumptions"]
    )

    # CLI and MCP agree with the Python CSV path.
    cli_out = folder / "cutoff-after-cli.yaml"
    cli_res = run_cli(
        "cash13-from-export", str(folder),
        "--balance-sheet", str(folder / "xero_bs.csv"),
        "--bank-account", "090",
        "--window-start", "2026-11-02",
        "--balance-sheet-date", "2026-11-01",
        "--receivables", str(aged_after),
        "--paid-invoices", str(inv_after),
        "--paid-receipts", str(rec_after),
        "--out", str(cli_out),
    )
    assert cli_res.returncode == 0, cli_res.stdout
    cli_data = json.loads(cli_res.stdout)["data"]
    assert cli_data["receivables_prediction"] == pred_after
    assert load_cash13_config(cli_out).receipts[0].start_week == 1

    mcp_res = _call(
        folder,
        "cash13_workbook",
        {
            "config": "cutoff-after-mcp.yaml",
            "out": "cutoff-after-mcp.xlsx",
            "export": {
                "balance_sheet": "xero_bs.csv",
                "bank_accounts": ["090"],
                "window_start": "2026-11-02",
                "balance_sheet_date": "2026-11-01",
                "receivables": aged_after.name,
                "paid_invoices": inv_after.name,
                "paid_receipts": rec_after.name,
            },
        },
    )
    assert "isError" not in mcp_res
    assert mcp_res["structuredContent"]["derived"]["receivables_prediction"] == pred_after
    assert load_cash13_config(folder / "cutoff-after-mcp.yaml").receipts[0].start_week == 1

    # 2. Clearance exactly on window_start (2026-11-02, outside opening snapshot 2026-11-01): excluded.
    aged_ws, inv_ws, rec_ws = _write_cutoff_csvs(folder, [("2026-11-02", 1000.0)], date(2026, 10, 12), "ws")
    cfg_ws, sum_ws = _lumbridge(
        window_start=start,
        balance_sheet_date=bs_date,
        receivables=aged_ws,
        payables=None,
        bas_accounts=None,
        paid_invoices=inv_ws,
        paid_receipts=rec_ws,
    )
    assert [(f.amount, f.start_week) for f in cfg_ws.receipts] == [(5000.0, 1)]
    assert sum_ws["receivables_prediction"]["eligible_paid_count"] == 5
    assert sum_ws["receivables_prediction"]["excluded_future_clearances"] == 1

    # 3. Clearance on the opening snapshot cutoff (2026-11-01): included, median moves open invoice to week 3.
    aged_on, inv_on, rec_on = _write_cutoff_csvs(folder, [("2026-11-01", 1000.0)], date(2026, 10, 11), "on")
    cfg_on, sum_on = _lumbridge(
        window_start=start,
        balance_sheet_date=bs_date,
        receivables=aged_on,
        payables=None,
        bas_accounts=None,
        paid_invoices=inv_on,
        paid_receipts=rec_on,
    )
    assert [(f.amount, f.start_week) for f in cfg_on.receipts] == [(5000.0, 3)]
    assert sum_on["receivables_prediction"]["eligible_paid_count"] == 6
    assert sum_on["receivables_prediction"]["excluded_future_clearances"] == 0
    assert sum_on["receivables_prediction"]["customer_predicted_count"] == 1
    assert sum_on["receivables_prediction"]["fallback_receipt_count"] == 0
    assert not any("Paid-history cutoff" in a for a in sum_on["assumptions"])

    # 4. Pre-cutoff instalment + post-cutoff final receipt: excluded, forecast stays week 1.
    aged_part, inv_part, rec_part = _write_cutoff_csvs(
        folder, [("2026-10-20", 400.0), ("2026-11-03", 600.0)], date(2026, 10, 13), "part"
    )
    cfg_part, sum_part = _lumbridge(
        window_start=start,
        balance_sheet_date=bs_date,
        receivables=aged_part,
        payables=None,
        bas_accounts=None,
        paid_invoices=inv_part,
        paid_receipts=rec_part,
    )
    assert [(f.amount, f.start_week) for f in cfg_part.receipts] == [(5000.0, 1)]
    assert sum_part["receivables_prediction"]["eligible_paid_count"] == 5
    assert sum_part["receivables_prediction"]["excluded_future_clearances"] == 1


def test_a_repeated_history_heading_is_refused_by_name(tmp_path, run_cli):
    invoices = _csv(tmp_path, "invoice,customer,issued_on,due_on,amount,amount\n"
                              "A,Fictional,2026-05-01,2026-05-31,100,999\n", "paid-invoices.csv")
    receipts = _csv(tmp_path, "invoice,customer,customer,received_on,amount\nA,x,y,2026-05-20,100\n", "paid-receipts.csv")
    result = run_cli("cash13-backtest", str(tmp_path), "--paid-invoices", str(invoices),
                     "--paid-receipts", str(receipts), "--as-of", "2026-06-01")
    assert result.returncode == 1
    assert json.loads(result.stdout)["error"]["message"] == "paid-invoices.csv has multiple amount columns"
    # Receipts are matched on the invoice, so a repeated customer column there stays harmless.
    assert len(_read_paid_history_csv(receipts, _PAID_RECEIPT_COLUMNS)) == 1
