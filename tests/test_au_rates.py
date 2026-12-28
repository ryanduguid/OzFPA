# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

from datetime import date

import pandas as pd
import pytest
import yaml

from pyfpa.au.rates import (
    JURISDICTIONS,
    load_gst_bas_data,
    load_payroll_tax_table,
    load_super_guarantee_table,
    payroll_tax_at,
    rate_at,
)


def test_sg_schedule_monotonic_and_current():
    table = load_super_guarantee_table()
    dates = [e.effective_from for e in table]
    assert dates == sorted(dates)
    rates = [e.rate for e in table]
    assert rates == sorted(rates), "SG rates have only ever risen"
    assert rate_at(table, date(2026, 8, 20)) == 0.12


def test_sg_rate_at_boundaries():
    table = load_super_guarantee_table()
    assert rate_at(table, date(2025, 6, 30)) == 0.115
    assert rate_at(table, date(2025, 7, 1)) == 0.12
    assert rate_at(table, "2024-07-01") == 0.115
    assert rate_at(table, pd.Period("2023-07", freq="M")) == 0.11


def test_sg_rate_before_schedule_raises():
    table = load_super_guarantee_table()
    with pytest.raises(ValueError, match="no rate effective"):
        rate_at(table, date(2010, 1, 1))


def test_every_entry_carries_source():
    for entry in load_super_guarantee_table():
        assert entry.source_url.startswith("https://www.ato.gov.au")


def test_payroll_tax_covers_all_jurisdictions():
    table = load_payroll_tax_table()
    covered = {e.jurisdiction for e in table}
    assert covered == set(JURISDICTIONS)
    for entry in table:
        assert 0 < entry.rate < 0.10, f"{entry.jurisdiction} rate implausible"
        assert entry.annual_threshold >= 0
        assert entry.source_url, f"{entry.jurisdiction} missing source"


def test_payroll_tax_lookup_selects_latest_effective():
    table = load_payroll_tax_table()
    entry = payroll_tax_at(table, "nsw", date(2026, 8, 20))
    assert entry.jurisdiction == "NSW"
    assert entry.effective_from <= date(2026, 8, 20)


def test_act_fy2027_change_is_effective_dated():
    # ACT lowered its threshold to $1.75m and moved to tiered rates
    # from 1 July 2026; the FY2026 entry must still resolve for FY2026.
    table = load_payroll_tax_table()
    before = payroll_tax_at(table, "ACT", date(2026, 6, 30))
    after = payroll_tax_at(table, "ACT", date(2026, 7, 1))
    assert before.rate == 0.0685
    assert before.annual_threshold == 2000000
    assert after.rate == 0.0675
    assert after.annual_threshold == 1750000


def test_payroll_tax_unknown_jurisdiction_raises():
    table = load_payroll_tax_table()
    with pytest.raises(ValueError, match="unknown jurisdiction"):
        payroll_tax_at(table, "NZ", date(2026, 1, 1))


def test_gst_bas_data_shape():
    data = load_gst_bas_data()
    assert data["gst_rate"] == 0.10
    assert data["registration_threshold"] == 75000
    assert data["monthly_lodgment_threshold"] == 20000000
    assert set(data["quarterly_due"]) == {"09", "12", "03", "06"}
    assert data["monthly_due_day"] == 21


def test_lookups_past_the_verified_horizon_raise():
    sg = load_super_guarantee_table()
    payroll = load_payroll_tax_table()
    assert sg.reviewed_until == date(2027, 6, 30)
    assert payroll.reviewed_until == date(2027, 6, 30)
    assert rate_at(sg, date(2027, 6, 30)) == 0.12
    with pytest.raises(ValueError, match="verified only to 2027-06-30"):
        rate_at(sg, date(2027, 7, 1))
    with pytest.raises(ValueError, match="verified only to 2027-06-30"):
        payroll_tax_at(payroll, "NSW", pd.Period("2031-01", freq="M"))


def test_a_plain_list_of_entries_has_no_horizon():
    entries = list(load_super_guarantee_table())
    assert rate_at(entries, date(2031, 1, 1)) == 0.12


def test_payroll_tax_before_a_jurisdictions_first_entry_raises():
    table = load_payroll_tax_table()
    with pytest.raises(ValueError, match="no NSW payroll tax entry effective on 2000-01-01"):
        payroll_tax_at(table, "nsw", date(2000, 1, 1))


def test_a_reviewed_until_that_is_not_a_date_is_refused(monkeypatch):
    from pyfpa.au import rates

    # A quoted value loads as a string, which says nothing about the review date.
    monkeypatch.setattr(rates, "_load_yaml", lambda name: {"reviewed_until": "2027-06-30"})
    with pytest.raises(ValueError, match="gst_bas.yaml must state reviewed_until as an ISO date"):
        rates.require_dates_reviewed("gst_bas.yaml", date(2026, 9, 30))


def test_a_rate_table_is_parsed_once_and_each_caller_gets_its_own_copy(monkeypatch):
    from pyfpa.au import rates

    parses: list[str] = []
    real_safe_load = yaml.safe_load

    def counting_safe_load(text: str) -> object:
        parses.append(text)
        return real_safe_load(text)

    monkeypatch.setattr(yaml, "safe_load", counting_safe_load)
    first = rates.load_fbt_data()
    first.clear()
    assert rates.load_fbt_data(), "a caller's change reached the next caller"
    assert len(parses) <= 1


def test_cached_tables_and_nested_data_are_isolated():
    from pydantic import ValidationError

    from pyfpa.au import rates

    gst_first = rates.load_gst_bas_data()
    gst_first["quarterly_due"]["09"]["day"] = 1
    gst_first["online_concession_quarters"].append("12")
    gst_second = rates.load_gst_bas_data()
    assert gst_second["quarterly_due"]["09"]["day"] != 1
    assert "12" not in gst_second["online_concession_quarters"]

    sg_first = rates.load_super_guarantee_table()
    sg_len = len(sg_first)
    sg_first.clear()
    sg_second = rates.load_super_guarantee_table()
    assert len(sg_second) == sg_len
    with pytest.raises(ValidationError):
        sg_second[0].rate = 0.99

    pt_first = rates.load_payroll_tax_table()
    pt_len = len(pt_first)
    pt_first.clear()
    pt_second = rates.load_payroll_tax_table()
    assert len(pt_second) == pt_len
    with pytest.raises(ValidationError):
        pt_second[0].rate = 0.99


def test_monkeypatching_load_yaml_bypasses_schedule_caches(monkeypatch):
    from pyfpa.au import rates

    fake_sg = {
        "reviewed_until": date(2028, 6, 30),
        "schedule": [{"from": "2026-07-01", "rate": 0.15, "source_url": "https://www.ato.gov.au"}],
    }
    fake_pt = {
        "reviewed_until": date(2028, 6, 30),
        "jurisdictions": [{
            "jurisdiction": "NSW",
            "from": "2026-07-01",
            "rate": 0.05,
            "annual_threshold": 1_000_000,
            "source_url": "https://example.test",
        }],
    }
    monkeypatch.setattr(
        rates,
        "_load_yaml",
        lambda name: fake_sg if name == "super_guarantee.yaml" else fake_pt,
    )
    sg = rates.load_super_guarantee_table()
    assert len(sg) == 1 and sg[0].rate == 0.15 and sg.reviewed_until == date(2028, 6, 30)
    pt = rates.load_payroll_tax_table()
    assert len(pt) == 1 and pt[0].rate == 0.05 and pt.reviewed_until == date(2028, 6, 30)
