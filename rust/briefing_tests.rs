use std::{collections::BTreeMap, fs};

use calamine::{Data, Reader, Xlsx, open_workbook};
use yaml_serde::Value;

use super::*;
use crate::{Score, cash13, forecast_to_excel, magnitude_cap, persistent_miss, render_scorecard};

fn monthly() -> MonthlyTable {
    yaml_serde::from_str(
        "2026-08: {revenue: 900.5, ebitda: -3.5, net_income: -0.4, ending_cash: 11}
         \n2026-07: {revenue: 100.5, ebitda: 4.5, net_income: 1, ending_cash: 3000}",
    )
    .unwrap()
}

#[test]
fn briefing_totals_unrounded_flows_and_uses_only_the_final_balance() {
    let report = to_briefing_md(&monthly(), None, None).unwrap();
    assert_eq!(
        report,
        "\
# Cash Flow Briefing

## Headline

- **Revenue:** $1,001
- **EBITDA:** $1
- **Net income:** $1
- **Ending cash:** $11

## Monthly

| Month | Revenue | EBITDA | Net Income | Ending Cash |
|---|---|---|---|---|
| 2026-07 | $100 | $4 | $1 | $3,000 |
| 2026-08 | $900 | -$4 | -$0 | $11 |
"
    );
}

#[test]
fn integers_keep_low_bits_and_floats_recover_a_small_amount_between_large_values() {
    let mut rows = MonthlyTable::new();
    for (index, ebitda) in [1e20, 1.0, -1e20, 0.0].into_iter().enumerate() {
        rows.insert(
            format!("2026-0{}", index + 1),
            BTreeMap::from([
                ("revenue".into(), Value::from((1_i64 << 62) + 3)),
                ("ebitda".into(), Value::from(ebitda)),
                ("net_income".into(), Value::from(false)),
                ("ending_cash".into(), Value::from(i64::MIN)),
            ]),
        );
    }
    let report = to_briefing_md(&rows, Some("July board meeting"), None).unwrap();
    assert!(report.starts_with("# July board meeting\n"));
    assert!(report.contains("**Revenue:** $18,446,744,073,709,551,628\n"));
    assert_eq!(report.matches("$4,611,686,018,427,387,907").count(), 4);
    assert!(report.contains("**EBITDA:** $1\n"));
    assert_eq!(report.matches("-$9,223,372,036,854,775,808").count(), 5);
}

#[test]
fn briefings_distinguish_an_unknown_history_from_zero_or_more_negative_weeks() {
    for (list, expected) in [
        (None, None),
        (Some(&[][..]), Some("none")),
        (Some(&[2][..]), Some("1 (week 2)")),
        (Some(&[2, 6][..]), Some("2 (weeks 2 and 6)")),
        (Some(&[2, 6, 8][..]), Some("3 (weeks 2, 6 and 8)")),
    ] {
        let runway = BriefingRunway {
            min_cash: i64::MIN.into(),
            min_week: 6,
            first_negative_week: Some(2),
            negative_weeks: list,
        };
        let report = to_briefing_md(&monthly(), None, Some(runway)).unwrap();
        assert!(report.contains("**Trough:** -$9,223,372,036,854,775,808 (week 6)\n"));
        assert!(report.contains("**First negative week:** week 2\n"));
        let weeks = report
            .lines()
            .find_map(|line| line.strip_prefix("- **Weeks below zero:** "));
        assert_eq!(weeks, expected);
    }
}

#[test]
fn weekly_summaries_and_saved_runway_receipts_render_identically() {
    let weekly = cash13("opening_cash: 0", None).unwrap();
    let base = &weekly.scenarios[0];
    let receipt = Cash13Runway::from(base);
    let report = to_briefing_md(&monthly(), None, Some(base.into())).unwrap();
    assert_eq!(
        to_briefing_md(&monthly(), None, Some((&receipt).into())).unwrap(),
        report
    );
    assert!(report.contains("**Trough:** $0 (week 1)\n- **First negative week:** none\n- **Weeks below zero:** none\n\n## Monthly"));
}

#[test]
fn missing_and_nonfinite_values_cannot_produce_a_partial_briefing() {
    assert_eq!(
        to_briefing_md(&MonthlyTable::new(), None, None).unwrap_err(),
        "forecast_df has no rows to brief"
    );
    let mut rows = monthly();
    for row in rows.values_mut() {
        row.remove("revenue");
        row.remove("ebitda");
    }
    assert_eq!(
        to_briefing_md(&rows, None, None).unwrap_err(),
        "forecast_df missing required columns: ['ebitda', 'revenue']"
    );
    let mut rows = monthly();
    rows.get_mut("2026-07").unwrap().remove("ending_cash");
    assert_eq!(to_briefing_md(&rows, None, None).unwrap_err(), FINITE);
    for value in [
        Value::Null,
        "1".into(),
        f64::NAN.into(),
        f64::INFINITY.into(),
        f64::NEG_INFINITY.into(),
    ] {
        rows.get_mut("2026-07")
            .unwrap()
            .insert("ending_cash".into(), value);
        assert_eq!(to_briefing_md(&rows, None, None).unwrap_err(), FINITE);
    }
    for row in rows.values_mut() {
        row.insert("ending_cash".into(), 0.into());
        row.insert("revenue".into(), f64::MAX.into());
    }
    assert_eq!(to_briefing_md(&rows, None, None).unwrap_err(), FINITE);
    let runway = BriefingRunway {
        min_cash: f64::NAN.into(),
        min_week: 2,
        first_negative_week: None,
        negative_weeks: None,
    };
    assert_eq!(
        to_briefing_md(&monthly(), None, Some(runway)).unwrap_err(),
        FINITE
    );
}

#[test]
fn caps_work_for_losses_and_zero_and_misses_use_only_the_trailing_window() {
    for (old, new, cap, expected) in [
        (100.0, 200.0, 0.25, 125.0),
        (-100.0, -200.0, 0.25, -125.0),
        (-100.0, 0.0, 0.25, -75.0),
        (10.0, 11.0, 0.25, 11.0),
        (0.0, 11.0, 0.25, 11.0),
        (5.0, 11.0, 0.0, 5.0),
    ] {
        assert_eq!(magnitude_cap(old, new, cap), expected);
    }
    assert!(persistent_miss(&[-1., 2., 3.], 2, 1.).unwrap());
    assert!(persistent_miss(&[-3., -2.], 2, 1.).unwrap());
    assert!(!persistent_miss(&[1., 2.], 2, 1.).unwrap());
    assert!(!persistent_miss(&[-3., 2.], 2, 0.).unwrap());
    assert!(!persistent_miss(&[4.], 2, 0.).unwrap());
    assert_eq!(
        persistent_miss(&[], 0, 0.).unwrap_err(),
        "k must be at least one"
    );
}

#[test]
fn scorecards_keep_input_period_order_and_skip_unscored_months() {
    let score = Score {
        fitness: 0.12345,
        per_line: BTreeMap::from([("cash".into(), 0.241), ("sales".into(), -0.02)]),
        weights: BTreeMap::new(),
        actual_signs: BTreeMap::new(),
    };
    let report = render_scorecard(&[
        ("May", Some(&score)),
        ("June", None),
        ("April", Some(&score)),
    ]);
    assert_eq!(
        report,
        "# Forecast Scorecard\n\n| Period | Fitness (lower=better) | Per-line error |\n|---|--:|---|\n| May | 0.1235 | cash +24.1%, sales -2.0% |\n| April | 0.1235 | cash +24.1%, sales -2.0% |\n"
    );
}

#[test]
fn monthly_workbook_keeps_types_dates_and_scenario_labels_as_text() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("nested/report.XLSX");
    let mut table = monthly();
    for row in table.values_mut() {
        row.insert("approved".into(), true.into());
        row.insert("note".into(), "=1+2".into());
    }
    let mut weekly = cash13("opening_cash: 0", None).unwrap();
    weekly.scenarios[0].scenario = "#N/A".into();
    forecast_to_excel(&table, &path, Some(&weekly.scenarios)).unwrap();
    let mut book: Xlsx<_> = open_workbook(&path).unwrap();
    assert_eq!(book.sheet_names(), ["Forecast", "Scenarios"]);
    let sheet = book.worksheet_range("Forecast").unwrap();
    assert_eq!(sheet[(0, 1)], Data::String("approved".into()));
    assert_eq!(sheet[(1, 1)], Data::Bool(true));
    assert_eq!(sheet[(2, 2)], Data::Float(-3.5));
    assert_eq!(sheet[(1, 5)], Data::String("=1+2".into()));
    let Data::DateTime(day) = &sheet[(1, 0)] else {
        panic!("missing date")
    };
    assert_eq!(day.to_ymd_hms_milli(), (2026, 7, 1, 0, 0, 0, 0));
    assert_eq!(
        book.worksheet_range("Scenarios").unwrap()[(1, 0)],
        Data::String("#N/A".into())
    );
    drop(book);
    forecast_to_excel(&table, &path, None).unwrap();
    let book: Xlsx<_> = open_workbook(path).unwrap();
    assert_eq!(book.sheet_names(), ["Forecast"]);
}

#[test]
fn incomplete_or_invalid_tables_preserve_existing_output_and_do_not_stage_files() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("prior.xlsx");
    fs::write(&path, "prior").unwrap();
    let mut table = monthly();
    assert!(forecast_to_excel(&table, folder.path().join("wrong.xls"), None).is_err());
    for cell in [
        Value::Null,
        f64::NAN.into(),
        f64::INFINITY.into(),
        Value::Sequence(vec![]),
    ] {
        table
            .get_mut("2026-08")
            .unwrap()
            .insert("ebitda".into(), cell);
        assert!(forecast_to_excel(&table, &path, None).is_err());
    }
    table.get_mut("2026-08").unwrap().remove("ebitda");
    assert!(forecast_to_excel(&table, &path, None).is_err());
    assert!(forecast_to_excel(&table, folder.path().join("absent/copy.xlsx"), None).is_err());
    let table = MonthlyTable::from([("2026-13".into(), BTreeMap::new())]);
    assert!(forecast_to_excel(&table, &path, None).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"prior");
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
}

#[test]
fn invalid_comparisons_cannot_overwrite_an_existing_workbook() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("report.xlsx");
    fs::write(&path, b"existing").unwrap();
    let mut scenarios = cash13("opening_cash: 0", None).unwrap().scenarios;
    assert!(forecast_to_excel(&monthly(), &path, Some(&[])).is_err());
    scenarios[0].min_cash = f64::NAN;
    assert!(forecast_to_excel(&monthly(), &path, Some(&scenarios)).is_err());
    scenarios[0].min_cash = 0.;
    scenarios[0].facility = Some(crate::Facility {
        min_headroom: f64::INFINITY,
        first_headroom_breach_week: Some(1),
        headroom_breach_weeks: vec![1],
    });
    assert!(forecast_to_excel(&monthly(), &path, Some(&scenarios)).is_err());
    scenarios[0].facility.as_mut().unwrap().min_headroom = 10.;
    scenarios.extend(cash13("opening_cash: 0", None).unwrap().scenarios);
    assert!(forecast_to_excel(&monthly(), &path, Some(&scenarios)).is_err());
    scenarios[0].facility = None;
    scenarios[0].liquidity_covenant = Some(crate::LiquidityCovenant {
        first_min_liquidity_breach_week: None,
        min_liquidity_breach_weeks: Vec::new(),
    });
    let error = forecast_to_excel(&monthly(), &path, Some(&scenarios)).unwrap_err();
    assert_eq!(error, "scenario liquidity columns must match");
    assert_eq!(fs::read(&path).unwrap(), b"existing");
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
}

#[test]
fn excel_distinguishes_blank_notes_and_literal_labels_and_uses_numeric_cells() {
    use std::io::Read;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("report.xlsx");
    let mut table = monthly();
    for (index, row) in table.values_mut().enumerate() {
        row.insert("revenue".into(), Value::from((1_i64 << 62) + 3));
        row.insert("note".into(), if index == 0 { "" } else { "  " }.into());
    }
    let mut scenarios = cash13("opening_cash: 0", None).unwrap().scenarios;
    let base = &mut scenarios[0];
    base.scenario = "=1+2".into();
    base.first_negative_week = Some(1);
    base.negative_weeks = vec![1, 2];
    base.min_cash = -5.0;
    base.facility = Some(crate::Facility {
        min_headroom: -1.0,
        first_headroom_breach_week: Some(1),
        headroom_breach_weeks: vec![1],
    });
    forecast_to_excel(&table, &path, Some(&scenarios)).unwrap();
    let mut book: Xlsx<_> = open_workbook(&path).unwrap();
    let rows = book.worksheet_range("Forecast").unwrap();
    assert_eq!(rows[(1, 4)], Data::Empty);
    assert_eq!(rows[(2, 4)], Data::String("  ".into()));
    assert_eq!(rows[(1, 5)], Data::Float((1_u64 << 62) as f64));
    let summary = book.worksheet_range("Scenarios").unwrap();
    assert_eq!(summary[(1, 0)], Data::String("=1+2".into()));
    assert_eq!(summary[(1, 4)], Data::String("1, 2".into()));
    // A decimal integer spelling would be read by openpyxl as an exact
    // integer ending in 8000, not the binary64 value ending in 7904.
    let mut archive = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
    let mut xml = String::new();
    archive
        .by_name("xl/worksheets/sheet1.xml")
        .unwrap()
        .read_to_string(&mut xml)
        .unwrap();
    assert!(xml.contains("<v>4.611686018427388e18</v>"));
}

#[test]
fn empty_and_overwide_tables_do_not_wrap_the_excel_column_index() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("report.xlsx");
    forecast_to_excel(&MonthlyTable::new(), &path, None).unwrap();
    let saved = fs::read(&path).unwrap();
    let row = (0..16_384).map(|i| (i.to_string(), 1.into())).collect();
    let wide = MonthlyTable::from([("2026-07".into(), row)]);
    assert!(
        forecast_to_excel(&wide, &path, None)
            .unwrap_err()
            .contains("too many forecast columns")
    );
    assert_eq!(fs::read(&path).unwrap(), saved);
}
