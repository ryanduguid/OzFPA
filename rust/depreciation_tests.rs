use std::{fmt::Write, fs, path::Path};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::run;

const SCHEMA: &str = "calculation-evidence/1";
const MONTHS: &str = r#"{"months":["2026-10","2026-11","2026-12"]}"#;

fn save_evidence(path: &Path, calculation: &Value) {
    // The simple synthetic inputs below use sorted ASCII JSON keys and no floats.
    let mut digest = String::with_capacity(64);
    for byte in Sha256::digest(calculation.to_string()) {
        write!(digest, "{byte:02x}").unwrap();
    }
    let record =
        json!({"schema": SCHEMA, "calculation": calculation, "calculation_sha256": digest});
    fs::write(path, record.to_string()).unwrap();
}

fn result(args: &[&str]) -> Value {
    let output = run(args);
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{args:?}: {output:?}"
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn refuse(args: &[&str], message: &str) {
    let output = run(args);
    assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
    assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
    let actual = str::from_utf8(&output.stderr).unwrap();
    assert!(actual.contains(message), "{args:?}: {actual}");
}

#[test]
fn asset_movement_retains_scale_and_rounds_at_the_decimal_context_boundary() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("movement.json");
    let args = ["asset-movement", path.to_str().unwrap()];
    for (opening, additions, depreciation, closing, tolerance, gap, closes) in [
        ("10.00", "2.00", "1.00", "11.01", "0.01", "0.01", true),
        (
            "10.00", "2.00", "1.00", "11.01001", "0.01", "0.01001", false,
        ),
        ("-0.00", "0E+3", "0.000", "0", "0", "0.000", true),
        ("10", "2", "1", "11", "-0.01", "0", false),
        (
            "1234567890123456789012345678",
            ".5",
            ".5",
            "1234567890123456789012345677",
            "0",
            "-1",
            false,
        ),
        (
            "1E-1000040",
            "3E-1000040",
            "0",
            "0",
            "0",
            "0E-1000026",
            true,
        ),
    ] {
        let input = json!({"opening": opening, "additions": additions, "depreciation": depreciation,
            "closing": closing, "tolerance": tolerance});
        fs::write(&path, input.to_string()).unwrap();
        let checked = result(&args);
        assert_eq!(checked["opening"], opening);
        assert_eq!(checked["closing"], closing);
        assert_eq!(checked["gap"], gap);
        assert_eq!(checked["closes"], closes);
        assert_eq!(
            checked["reasons"].as_array().unwrap().len(),
            usize::from(!closes)
        );
    }
    fs::write(
        &path,
        r#"{"opening":"9e999999","additions":"9e999999","depreciation":"0","closing":"0"}"#,
    )
    .unwrap();
    refuse(&args, "Overflow");
    fs::write(
        &path,
        r#"{"opening":"infinity","additions":"0","depreciation":"0","closing":"0"}"#,
    )
    .unwrap();
    refuse(&args, "opening must be a finite decimal");
}

#[test]
fn evidence_uses_recorded_additions_and_refuses_an_inexact_or_inconsistent_movement() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("evidence.json");
    let evidence = ["depreciation-evidence", path.to_str().unwrap()];
    let mut calculation = json!({
        "schema": SCHEMA, "call": {"status": "COMPUTED"}, "validation": {"accepted": true, "findings": ["note: verified"]},
        "normalised": {"values": {"opening_wdv": "10.00", "closing_wdv": "11.00", "range_dep": "1.00"}},
        "upstream": {"response": {"opening_wdv": "10", "closing_wdv": "11", "range_dep": "1", "cost_additions": "2.00"}}
    });
    save_evidence(&path, &calculation);
    let record = result(&evidence);
    assert_eq!(record["label"], "evidence");
    assert_eq!(record["additions"], "2.00");
    assert_eq!(record["accepted"], true);
    assert_eq!(record["usable"], true);
    assert_eq!(record["blocking_findings"], json!([]));
    assert_eq!(record["synthetic_input"], false);

    calculation["normalised"]["values"]["cost_additions"] = json!("2.01");
    save_evidence(&path, &calculation);
    refuse(
        &evidence,
        "upstream and normalised cost_additions figures do not agree",
    );
    calculation["upstream"] = Value::Null;
    for (figures, reason) in [
        (
            json!({"opening_wdv": "10.00", "closing_wdv": "7.00", "range_dep": "1.00", "cost_additions": "-2.00"}),
            "provider additions and depreciation must be non-negative",
        ),
        (
            json!({"opening_wdv": "1e30", "closing_wdv": "1e30", "range_dep": "0", "cost_additions": ".01"}),
            "provider movement exceeds the supported decimal range",
        ),
        (
            json!({"opening_wdv": "10.00", "closing_wdv": "11.00", "cost_additions": "2.00"}),
            "provider additions need opening, closing and depreciation figures",
        ),
    ] {
        calculation["normalised"]["values"] = figures;
        save_evidence(&path, &calculation);
        let record = result(&evidence);
        assert_eq!(record["usable"], false, "{record}");
        assert!(
            record["refusal_reasons"]
                .as_array()
                .unwrap()
                .contains(&json!(reason)),
            "{record}"
        );
    }
}

#[test]
fn sealed_evidence_still_requires_supported_fields_and_a_producer_verdict() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("evidence.json");
    let args = ["depreciation-evidence", path.to_str().unwrap()];
    let calculation = json!({"schema": SCHEMA, "call": {"status": "COMPUTED"},
        "normalised": {"values": {"range_dep": "1.00"}}, "validation": {"accepted": true}});
    for (pointer, value, message) in [
        (
            "/schema",
            json!("future/2"),
            "the calculation block names schema",
        ),
        ("/normalised", json!([]), "calculation.normalised is list"),
        (
            "/normalised/values/range_dep",
            json!("none"),
            "range_dep is not a decimal",
        ),
        (
            "/normalised/values/range_dep",
            json!("sNaN"),
            "range_dep is not finite",
        ),
        (
            "/normalised/values/range_dep",
            json!(1),
            "range_dep is int, not a decimal string",
        ),
        (
            "/validation/accepted",
            json!("true"),
            "calculation.validation.accepted is str",
        ),
        (
            "/validation",
            json!({"accepted":true, "findings": ["note: checked", null]}),
            "calculation.validation.findings[1] is NoneType",
        ),
        (
            "/validation",
            json!({"accepted":true, "findings": false}),
            "calculation.validation.findings is bool, not an array",
        ),
    ] {
        let mut modified = calculation.clone();
        *modified.pointer_mut(pointer).unwrap() = value;
        save_evidence(&path, &modified);
        refuse(&args, message);
    }
}

#[test]
fn depreciation_schedule_rejects_unsupported_charges_and_bad_purchase_alignment() {
    let folder = tempfile::tempdir().unwrap();
    let evidence = folder.path().join("evidence.json");
    let config = folder.path().join("months.json");
    let args = [
        "depreciation-schedule",
        evidence.to_str().unwrap(),
        config.to_str().unwrap(),
    ];
    let mut calculation = json!({"schema": SCHEMA, "call": {"status":"COMPUTED"},
        "normalised": {"values": {"range_dep": "0.04"}}, "validation": {"accepted":true}});
    fs::write(&config, MONTHS).unwrap();
    save_evidence(&evidence, &calculation);
    let schedule = result(&args);
    let rows = schedule.as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for (row, (month, amount)) in
        rows.iter()
            .zip([("2026-10", 0.02), ("2026-11", 0.01), ("2026-12", 0.01)])
    {
        assert_eq!(row["month"], month);
        assert_eq!(row["depreciation_expense"], amount);
    }

    fs::write(&config, r#"{"months":["2026-10","2026-10","2026-11"],"purchases":[{"month":"2026-10","amount":120},{"month":"2026-10","amount":-20},{"month":"2026-11","amount":25}]}"#).unwrap();
    let rows = result(&args);
    assert_eq!(rows[0]["cash_effect"], -120.0);
    assert_eq!(rows[1]["cash_effect"], 20.0);
    assert_eq!(rows[2]["cash_effect"], -25.0);
    fs::write(&config, r#"{"months":["2026-10","2026-11"],"purchases":[{"month":"2026-10","amount":120},{"month":"2026-10","amount":-20}]}"#).unwrap();
    refuse(&args, "cannot reindex on an axis with duplicate labels");
    fs::write(&config, r#"{"months":[]}"#).unwrap();
    refuse(&args, "no months to spread the charge across");

    fs::write(&config, MONTHS).unwrap();
    for (charge, message) in [
        ("1.001", "not a whole-cent amount"),
        ("1E+100", "too many digits to spread in cents"),
        ("1E+309", "outside the range a forecast series can carry"),
    ] {
        calculation["normalised"]["values"]["range_dep"] = json!(charge);
        save_evidence(&evidence, &calculation);
        refuse(&args, message);
    }
    calculation["validation"]["accepted"] = json!(false);
    save_evidence(&evidence, &calculation);
    refuse(
        &args,
        "the producer's own validation block did not accept the response",
    );
}
