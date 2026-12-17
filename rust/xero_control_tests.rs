use std::fs;

use serde_json::{Value, json};

use super::run;

const CONTROL: &str = "--gst-exclusive-control";
const TRACKING: &str = "--tracking-comparison";

fn read(args: &[&str]) -> Value {
    let output = run(args);
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn xero_control_compares_the_selected_income_and_preserves_the_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("period.csv");
    let file = path.to_str().unwrap();
    fs::write(
        &path,
        "Code,Account,Amount\n0200,Workshop,900\n,Interest Income,200\n,Sales,-5\n300,Other,1\n",
    )
    .unwrap();
    let original = read(&["xero-report", file]);
    assert!(original.get("gst_inclusive").is_none());
    for (amount, expected) in [
        ("1100", json!(false)),
        ("1000", json!(true)),
        ("900", Value::Null),
    ] {
        let mut checked = read(&["xero-report", file, CONTROL, amount]);
        assert_eq!(
            checked.as_object_mut().unwrap().remove("gst_inclusive"),
            Some(expected)
        );
        assert_eq!(checked, original);
    }
    for amount in ["990", "1010"] {
        fs::write(&path, format!("Account,Amount\nSales,{amount}\n")).unwrap();
        let checked = read(&["xero-report", file, CONTROL, "1000"]);
        assert_eq!(checked.get("gst_inclusive"), Some(&Value::Null));
    }
}

#[test]
fn xero_control_checks_tracking_totals_before_comparing_revenue() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tracking.csv");
    let file = path.to_str().unwrap();
    let header = "Profit and Loss\nAccount,East,Unassigned,Total\n";
    fs::write(&path, format!("{header}Sales,1000,100,1100\n")).unwrap();
    let args = ["xero-report", file, TRACKING, CONTROL, "1000"];
    let result = read(&args);
    assert_eq!(result["gst_inclusive"], true);
    assert_eq!(result["by_account"]["Sales"], 1100.0);
    assert_eq!(
        result,
        read(&["xero-report", file, CONTROL, "1000", TRACKING])
    );
    fs::write(&path, format!("{header}Sales,1000,100,1100.01\n")).unwrap();
    let failed = run(&args);
    assert_eq!(failed.status.code(), Some(2));
    assert!(failed.stdout.is_empty());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("total"));
}

#[test]
fn xero_control_refuses_invalid_or_repeated_options_before_opening_a_report() {
    let missing = "missing.csv";
    let mut cases = vec![
        vec!["xero-report"],
        vec!["xero-report", missing, CONTROL],
        vec!["xero-report", missing, TRACKING, TRACKING],
        vec!["xero-report", missing, CONTROL, "1", CONTROL, "2"],
        vec!["xero-report", missing, "--unknown"],
    ];
    for amount in ["", "0", "-1", "NaN", "inf", "1e309", "1,000"] {
        cases.push(vec!["xero-report", missing, CONTROL, amount]);
    }
    for args in cases {
        let failed = run(&args);
        let message = String::from_utf8_lossy(&failed.stderr);
        assert_eq!(failed.status.code(), Some(2), "{args:?}");
        assert!(failed.stdout.is_empty());
        assert!(message.contains(CONTROL), "{args:?}: {message}");
    }
}
