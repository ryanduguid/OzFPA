use std::fs;

use au_fpa_pack::{
    format_au_date, fy_half_label, fy_label, fy_month_range, fy_quarter_label,
    fy_summary_from_config, fy_year, read_pl_csv, reconcile_from_config,
    variance_summary_from_config,
};
use chrono::NaiveDate;
use serde_json::{Value, json};

#[test]
fn fiscal_dates_keep_july_first_even_in_a_leap_year() {
    let months = fy_month_range(2024).unwrap();
    assert_eq!(months.len(), 12);
    assert_eq!((&*months[0], &*months[11]), ("2023-07", "2024-06"));
    for (i, month) in months.iter().enumerate() {
        let day = format!("{month}-15").parse().unwrap();
        assert_eq!(fy_year(day), 2024);
        assert_eq!(fy_label(day), "FY2024");
        assert_eq!(fy_half_label(day), format!("{}H FY2024", i / 6 + 1));
        assert_eq!(fy_quarter_label(day), format!("Q{} FY2024", i / 3 + 1));
    }
    assert_eq!(
        format_au_date(NaiveDate::from_ymd_opt(2024, 2, 29).unwrap()),
        "29/02/2024"
    );
    assert_eq!(fy_month_range(2).unwrap()[0], "0001-07");
    assert_eq!(fy_month_range(9999).unwrap()[11], "9999-06");
    for year in [i32::MIN, 1, 10000] {
        assert!(fy_month_range(year).is_err());
    }
}

#[test]
fn calendar_order_preserves_sparse_periods_exact_integers_and_compensated_floats() {
    let widened = fy_summary_from_config(
        "2026-07: {x: 9223372036854775807}\n2026-08: {x: 2}\n2027-07: {x: -1}",
        "fy",
    )
    .unwrap();
    assert_eq!(widened["FY2027"]["x"].as_u64(), Some(9223372036854775809));
    assert_eq!(widened["FY2028"]["x"].as_i64(), Some(-1));
    let cancellation = "2026-07: {flow: 140737488355328.0}\n2026-08: {flow: 0.01}\n2026-09: {flow: -140737488355328.0}";
    let totals = fy_summary_from_config(cancellation, "quarter").unwrap();
    assert_eq!(totals["Q1 FY2027"]["flow"].as_f64(), Some(0.01));
    let table = "2027-01: {units: 0, fees: null}
2026-09: {units: -9007199254740992, fees: 1}
2026-07: {units: 9007199254740993, fees: 10000000000000000.0}
2026-08: {fees: 1, units: 2}
2026-06: {units: 9223372036854775808, fees: -3}";
    let q = fy_summary_from_config(table, "quarter").unwrap();
    assert_eq!(
        q.keys().map(String::as_str).collect::<Vec<_>>(),
        ["Q4 FY2026", "Q1 FY2027", "Q3 FY2027"]
    );
    assert_eq!(q["Q4 FY2026"]["units"].as_u64(), Some(9223372036854775808));
    assert_eq!(q["Q1 FY2027"]["units"].as_i64(), Some(3));
    assert_eq!(q["Q1 FY2027"]["fees"].as_f64(), Some(10000000000000002.0));
    assert_eq!(q["Q3 FY2027"]["fees"].as_f64(), Some(0.0));
    assert!(fy_summary_from_config("{}", "fy").unwrap().is_empty());
    assert!(fy_summary_from_config("2027-06: {}", "half").unwrap()["2H FY2027"].is_empty());
}

#[test]
fn refuse_ambiguous_months_missing_lines_tags_and_unsafe_totals() {
    assert!(fy_summary_from_config("{}", "week").is_err());
    for text in [
        "2027-02-01: {sales: 1}",
        "2027-13: {sales: 1}",
        "2027-02: null",
        "2027-02: {sales: 1}\n2027-03: {cost: 1}",
        "2027-02: {sales: 1, sales: 2}",
        "2027-02: {sales: true}",
        "2027-02: {sales: '3'}",
        "2027-02: {sales: !money 3}",
        "2027-02: {sales: .inf}",
        "2027-02: {sales: 1e308}\n2027-03: {sales: 1e308}",
        "2027-02: {sales: 18446744073709551615}\n2027-03: {sales: 1}",
        "2027-02: {sales: -9223372036854775808}\n2027-03: {sales: -1}",
        "2027-02: {sales: 9007199254740993}\n2027-07: {sales: 1.0}",
    ] {
        assert!(fy_summary_from_config(text, "fy").is_err(), "{text}");
    }
}

fn command(args: &[&str]) -> Value {
    let output = super::run(args);
    assert!(
        output.status.success(),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}

fn refuse(args: &[&str], reason: &str) {
    let output = super::run(args);
    assert_eq!(output.status.code(), Some(2), "{args:?}");
    assert!(output.stdout.is_empty());
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(message.contains(reason), "{args:?}: {message}");
}

#[test]
fn complete_periods_refuse_gaps_partial_ends_and_empty_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("flow.yaml");
    let path = file.to_str().unwrap();
    let months: Vec<_> = fy_month_range(2027)
        .unwrap()
        .into_iter()
        .map(|key| format!("{key}: {{flow: 1}}\n"))
        .collect();
    for (by, width) in [("fy", 12), ("half", 6), ("quarter", 3)] {
        fs::write(&file, months[..width].concat()).unwrap();
        let ordinary = command(&["fy-summary", path, "--by", by]);
        assert_eq!(
            command(&["fy-summary", path, "--require-complete", "--by", by]),
            ordinary
        );
        fs::write(&file, months[1..width].concat()).unwrap();
        refuse(
            &["fy-summary", path, "--by", by, "--require-complete"],
            "complete",
        );
    }
    fs::write(&file, months[1..4].concat()).unwrap();
    refuse(
        &["fy-summary", path, "--by", "quarter", "--require-complete"],
        "complete",
    );
    fs::write(
        &file,
        [months[..3].concat(), months[6..9].concat()].concat(),
    )
    .unwrap();
    refuse(
        &["fy-summary", path, "--by", "quarter", "--require-complete"],
        "missing month",
    );
    fs::write(&file, "{}").unwrap();
    refuse(&["fy-summary", path, "--require-complete"], "complete");
}

#[test]
fn summary_command_reads_plain_month_tables_without_changing_the_input() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("months.json");
    let text = r#"{"2027-01":{"sales":-2},"2026-12":{"sales":20}}"#;
    fs::write(&file, text).unwrap();
    let path = file.to_str().unwrap();
    assert_eq!(
        command(&["fy-summary", path]),
        json!({"FY2027":{"sales":18}})
    );
    assert_eq!(
        command(&["fy-summary", path, "--by", "half"]),
        json!({"1H FY2027":{"sales":20},"2H FY2027":{"sales":-2}})
    );
    refuse(&["fy-summary", path, "--by", "month"], "by must be");
    refuse(&["fy-summary", path, "--unknown"], "Usage");
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn pl_csv_and_variance_share_amounts_and_keep_actual_account_order() {
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("plan.csv");
    let actual = dir.path().join("actual.csv");
    fs::write(
        &model,
        "Account,Amount\nSales,1250\nCafé,(90)\nFees,1\nOther,-\n",
    )
    .unwrap();
    fs::write(&actual, "\u{feff}Note,Amount,Account\r\n\"two\r\nlines\",(١_٠٠), Café \r\n,,\r\n,\"$1,200\",Sales\r\n,-,Other\r\n,,Fees\r\n").unwrap();
    let amounts = read_pl_csv(&actual).unwrap();
    assert_eq!(
        amounts.keys().map(String::as_str).collect::<Vec<_>>(),
        ["Café", "Sales", "Other", "Fees"]
    );
    let a = actual.to_str().unwrap();
    let m = model.to_str().unwrap();
    assert_eq!(
        command(&["pl-csv", a]),
        json!({"Café":-100.0,"Sales":1200.0,"Other":0.0,"Fees":0.0})
    );
    let result = command(&["variance-summary", "--csv", m, a, "--tolerance", "0.1"]);
    assert_eq!(result["net_variance"], 61.0);
    assert_eq!(result["outside_tolerance"], json!(["Fees"]));
    assert_eq!(result["largest_variance_line"], "Sales");
    assert_eq!(result["lines"][0]["variance_pct"], 0.1);
    assert_eq!(result["lines"][2]["variance_pct"], 0.0);
    assert!(result["lines"][3]["variance_pct"].is_null());
    let default = command(&["variance-summary", "--csv", m, a]);
    assert_eq!(
        default["outside_tolerance"],
        json!(["Café", "Sales", "Fees"])
    );
    refuse(
        &["variance-summary", "--csv", m, a, "--tolerance", "-1"],
        "tolerance",
    );
    refuse(
        &["variance-summary", "--csv", m, a, "--tolerance", "bad"],
        "tolerance",
    );
    refuse(&["variance-summary", "--csv", m, a, "--other"], "Usage");
    fs::write(&actual, "Account,Amount\nSales,1\nSales,2").unwrap();
    refuse(&["variance-summary", "--csv", m, a], "duplicate account");
}

#[test]
fn incomplete_or_ambiguous_records_never_return_a_partial_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ledger.csv");
    assert!(read_pl_csv(&file).unwrap_err().contains("not found"));
    fs::write(&file, b"Account,Amount\n\xff,1").unwrap();
    assert!(read_pl_csv(&file).is_err());
    fs::write(&file, "Account,Amount\n").unwrap();
    assert!(read_pl_csv(&file).unwrap().is_empty());
    for (text, reason) in [
        ("", "expected columns"),
        ("Account,Amount, ", "unnamed"),
        ("Amount,Account,Account", "duplicate"),
        ("Account,Amount\nA,1\nA ,bad", "duplicate account"),
        ("Account,Amount\nA,1\nB", "missing amount field"),
        ("Account,Amount\nA,1\nB,1,000", "extra fields"),
        ("Account,Amount\nA,1\nB,2,", "extra fields"),
        ("Account,Amount,Note\n,,memo", "missing account"),
        ("Account,Amount\n\"A\nB\",2\n,1", "row 4"),
        ("Account,Amount\nA,NaN", "finite"),
        ("Account,Amount\nA,1e309", "finite"),
        ("Account,Amount\nA,1__2", "finite"),
        ("Account,Amount\nA,\"12", "unexpected end"),
        ("Account,Amount\n\"A\"X,12", "expected"),
    ] {
        fs::write(&file, text).unwrap();
        refuse(&["pl-csv", file.to_str().unwrap()], reason);
    }
}

#[test]
fn reconciliation_keeps_legacy_coercions_separate_from_strict_numeric_controls() {
    let input = "model: {x: '١_٢.٥', y: true}\nactual: {y: 1, x: '12.5'}\ntolerance: false";
    let rows = reconcile_from_config(input).unwrap();
    assert_eq!(rows[0].line, "y");
    assert!(rows.iter().all(|r| r.within_tolerance));
    for (input, reason) in [
        ("model: []", "model must be an object"),
        ("model: {1: 2}", "line names must be strings"),
        ("model: {b: 1, c: 2}\nactual: {a: 3, c: 2}", "['a', 'b']"),
        ("model: {a: 0}\nactual: {a: 1, b: 2}", "['b']"),
        (
            "model: {x: 1}\nactual: {x: 2}\ntolerance: bad",
            "tolerance must be a number",
        ),
        (
            "model: {x: '1_'}\nactual: {x: 2}",
            "operands must be finite",
        ),
        (
            "model: {x: 1e308}\nactual: {x: -1e308}",
            "variance must be finite",
        ),
        (
            "model: {x: 1e308}\nactual: {x: 1e-308}",
            "percentage must be finite",
        ),
    ] {
        assert!(
            reconcile_from_config(input).unwrap_err().contains(reason),
            "{input}"
        );
    }
    for input in [
        "model: {x: true}",
        "model: {x: '1'}",
        "tolerance: true",
        "tolerance: -0.1",
    ] {
        assert!(variance_summary_from_config(input).is_err());
    }
    let tied = variance_summary_from_config("model: {a: 1, b: 3}\nactual: {b: 2, a: 2}").unwrap();
    assert_eq!(tied.largest_variance_line.as_deref(), Some("b"));
    assert_eq!(tied.net_variance, 0.0);
}
