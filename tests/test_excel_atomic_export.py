# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

import errno
import os
import stat
import subprocess
import sys
import zipfile
from pathlib import Path

import pandas as pd
import pytest
from openpyxl import Workbook, load_workbook

from pyfpa.excel.model_workbook import model_to_excel
from pyfpa.io.atomic import staged_output
from pyfpa.io.reporting import forecast_to_excel

REPO = Path(__file__).resolve().parents[1]


def export_model(path):
    from pyfpa.config.loader import load_config

    model_to_excel(load_config(REPO / "examples/ridgeline/config.yaml"), path)


def export_forecast(path):
    forecast_to_excel(pd.DataFrame({"revenue": [12.5]}), path)


@pytest.mark.parametrize("export", [export_model, export_forecast])
@pytest.mark.parametrize("existing", [False, True])
def test_failed_save_preserves_destination_and_removes_staging(tmp_path, monkeypatch, export, existing):
    destination = tmp_path / "report.xlsx"
    if existing:
        destination.write_bytes(b"previous report")
    original = set(tmp_path.iterdir())

    def fail_save(self, path, **kwargs):
        path.write(b"incomplete archive")
        raise OSError("disk full")

    if export is export_forecast:
        monkeypatch.setattr(pd.DataFrame, "to_excel", fail_save)
    else:
        monkeypatch.setattr(Workbook, "save", fail_save)
    with pytest.raises(OSError, match="disk full"):
        export(destination)
    assert set(tmp_path.iterdir()) == original
    if existing:
        assert destination.read_bytes() == b"previous report"


@pytest.mark.parametrize("export", [export_model, export_forecast])
def test_success_replaces_existing_workbook_and_cleans_staging(tmp_path, export):
    destination = tmp_path / "report.xlsx"
    destination.write_bytes(b"previous report")
    export(destination)
    workbook = load_workbook(destination)
    try:
        assert workbook.sheetnames in (["Assumptions", "Model", "Checks"], ["Forecast"])
    finally:
        workbook.close()
    assert list(tmp_path.iterdir()) == [destination]


@pytest.mark.skipif(os.name == "nt", reason="POSIX mode bits are checked on Linux")
def test_replacement_retains_restricted_permissions(tmp_path):
    destination = tmp_path / "report.xlsx"
    destination.write_bytes(b"previous report")
    destination.chmod(0o600)
    export_forecast(destination)
    assert stat.S_IMODE(destination.stat().st_mode) == 0o600


@pytest.mark.skipif(os.name == "nt", reason="Windows symlinks can require elevated privileges")
def test_replacement_keeps_existing_symlink(tmp_path):
    target = tmp_path / "actual.xlsx"
    target.write_bytes(b"previous report")
    destination = tmp_path / "report.xlsx"
    destination.symlink_to(target)
    export_forecast(destination)
    assert destination.is_symlink()
    workbook = load_workbook(target)
    try:
        assert workbook.sheetnames == ["Forecast"]
    finally:
        workbook.close()
    assert set(tmp_path.iterdir()) == {target, destination}


@pytest.mark.parametrize("export", [export_model, export_forecast])
def test_failed_replacement_preserves_previous_report(tmp_path, monkeypatch, export):
    destination = tmp_path / "report.xlsx"
    destination.write_bytes(b"previous report")

    def fail_replace(source, target):
        assert Path(source).is_file()
        raise PermissionError("workbook is open")

    monkeypatch.setattr("pyfpa.io.atomic.os.replace", fail_replace)
    with pytest.raises(PermissionError, match="workbook is open"):
        export(destination)
    assert destination.read_bytes() == b"previous report"
    assert list(tmp_path.iterdir()) == [destination]


@pytest.mark.skipif(sys.platform != "win32", reason="only Windows refuses to replace an open file")
def test_a_report_open_in_another_program_is_named_with_the_remedy(tmp_path):
    destination = tmp_path / "report.xlsx"
    destination.write_bytes(b"previous report")
    # Windows opens the file here without delete sharing, as Excel does.
    with destination.open("rb"):
        with pytest.raises(PermissionError) as refused:
            export_forecast(destination)
    assert refused.value.strerror == (
        "report.xlsx: Access is denied. If the file is open in Excel or another program, close it and try again."
    )
    assert (refused.value.errno, getattr(refused.value, "winerror")) == (errno.EACCES, 5)
    assert destination.read_bytes() == b"previous report"
    assert list(tmp_path.iterdir()) == [destination]


@pytest.mark.skipif(sys.platform != "win32", reason="these refusals are specific to Windows")
@pytest.mark.parametrize("cause", ["read-only file", "folder", "no delete permission"])
def test_a_refusal_for_another_reason_keeps_its_own_message(tmp_path, cause):
    def icacls(path, *args):
        subprocess.run(["icacls", str(path), *args], check=True, capture_output=True)

    everyone = "*S-1-1-0"
    folder = tmp_path / "reports"
    folder.mkdir()
    destination = folder / "Report.xlsx"
    if cause == "folder":
        destination.mkdir()
    else:
        destination.write_bytes(b"previous report")
    if cause == "read-only file":
        destination.chmod(stat.S_IREAD)
    if cause == "no delete permission":
        icacls(destination, "/inheritance:r", "/grant:r", f"{everyone}:(R,WA)")
        icacls(folder, "/deny", f"{everyone}:(DC)")
    try:
        with pytest.raises(PermissionError) as refused:
            # Another spelling of the name must not rename the file.
            with staged_output(folder / "REPORT.xlsx") as staged:
                staged.write_bytes(b"new report")
    finally:
        if cause == "no delete permission":
            icacls(folder, "/remove:d", everyone)
        if cause == "read-only file":
            destination.chmod(stat.S_IWRITE)
    assert getattr(refused.value, "winerror") == 5
    assert refused.value.strerror == "Access is denied"
    assert os.listdir(folder) == ["Report.xlsx"]
    assert destination.is_dir() or destination.read_bytes() == b"previous report"


def test_forecast_refuses_non_xlsx_destination(tmp_path):
    destination = tmp_path / "report.ods"
    with pytest.raises(ValueError, match=r"\.xlsx only"):
        export_forecast(destination)
    assert list(tmp_path.iterdir()) == []


def test_another_hard_link_retains_previous_report(tmp_path):
    destination = tmp_path / "report.xlsx"
    previous = tmp_path / "previous.xlsx"
    destination.write_bytes(b"previous report")
    os.link(destination, previous)
    export_forecast(destination)
    assert previous.read_bytes() == b"previous report"
    workbook = load_workbook(destination)
    try:
        assert workbook.sheetnames == ["Forecast"]
    finally:
        workbook.close()


def test_staged_verification_refuses_incomplete_archive(tmp_path, monkeypatch):
    destination = tmp_path / "report.xlsx"
    destination.write_bytes(b"previous report")

    def incomplete_save(self, stream):
        stream.write(b"incomplete archive")

    monkeypatch.setattr(Workbook, "save", incomplete_save)
    with pytest.raises(zipfile.BadZipFile):
        export_model(destination)
    assert destination.read_bytes() == b"previous report"
    assert list(tmp_path.iterdir()) == [destination]


@pytest.mark.parametrize("existing", [False, True])
def test_failed_comparison_save_preserves_destination_and_removes_staging(tmp_path, monkeypatch, existing):
    destination = tmp_path / "report.xlsx"
    if existing:
        destination.write_bytes(b"previous report")
    original = set(tmp_path.iterdir())
    comparison = pd.DataFrame({
        "min_cash": [100.0],
        "min_week": [1],
        "first_negative_week": pd.Series([pd.NA], dtype="Int64"),
        "negative_weeks": [[]],
        "ending_cash": [100.0],
    }, index=pd.Index(["base"], name="scenario"))

    def fail_save(self, stream):
        stream.write(b"incomplete archive")
        raise OSError("disk full")

    monkeypatch.setattr(Workbook, "save", fail_save)
    with pytest.raises(OSError, match="disk full"):
        forecast_to_excel(pd.DataFrame({"revenue": [12.5]}), destination, comparison)
    assert set(tmp_path.iterdir()) == original
    if existing:
        assert destination.read_bytes() == b"previous report"


def test_model_to_excel_refuses_formula_limits_before_replacement(tmp_path):
    from pyfpa.config.loader import load_config
    from pyfpa.config.schemas import DebtInstrument
    from pyfpa.excel.toolkit import EXCEL_FORMULA_LENGTH, check_formula_length

    check_formula_length("edge", "B", 2, "=" + "a" * EXCEL_FORMULA_LENGTH)
    with pytest.raises(ValueError, match=r"edge formula in B2 exceeds Excel's 8192-character limit"):
        check_formula_length("edge", "B", 2, "=" + "a" * (EXCEL_FORMULA_LENGTH + 1))

    base = load_config(REPO / "examples/ridgeline/config.yaml").model_copy(update={"horizon_months": 1})
    destination = tmp_path / "forecast.xlsx"
    destination.write_bytes(b"previous forecast")

    too_many_facilities = [
        DebtInstrument(name=f"Facility {n}", kind="loc", opening_balance=0.0, annual_rate=0.0)
        for n in range(256)
    ]
    with pytest.raises(ValueError, match="255 instruments"):
        model_to_excel(base.model_copy(update={"debt": too_many_facilities}), destination)
    assert destination.read_bytes() == b"previous forecast"

    model_to_excel(base.model_copy(update={"debt": too_many_facilities[:255]}), destination)
    after = destination.read_bytes()

    sample_channel = base.channels[0]
    too_many_channels = list(base.channels) + [
        sample_channel.model_copy(update={"name": f"Channel {n}", "annual_revenue": 0.0})
        for n in range(500)
    ]
    with pytest.raises(ValueError, match=r"cogs formula in B\d+ exceeds Excel's 8192-character limit"):
        model_to_excel(base.model_copy(update={"channels": too_many_channels}), destination)
    assert destination.read_bytes() == after
    assert list(tmp_path.iterdir()) == [destination]
