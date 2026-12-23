use std::{fs, io::Read};

use au_fpa_pack::{quarter_archive, quarter_close};
use serde_json::{Value, json};
use zip::ZipArchive;

use super::{output_manifest_tests::checksum, run};

fn quarter() -> Value {
    json!({
        "schema_version":"quarter-case.v1","currency":"AUD","entity":"Fiction, \"North\"",
        "opening_cash":"1000.00","opening_equity":"1040",
        "documents":[
            {"id":"I","book":"AR","counterparty":"Client","date":"2026-09-10","due_date":"2026-09-30",
             "amount":"110","apply_to":"","evidence":"Sale"},
            {"id":"P","book":"AP","counterparty":"Supplier","date":"2026-09-14","due_date":"2026-10-01",
             "amount":"70","apply_to":"","evidence":"Purchase"},
            {"id":"C","book":"AR","counterparty":"Client","date":"2026-10-12","due_date":"2026-10-12",
             "amount":"-10","apply_to":"I","evidence":"Approved credit"},
            {"id":"N","book":"AR","counterparty":"Client","date":"2026-11-10","due_date":"2026-12-25",
             "amount":"10","apply_to":"","evidence":"Later sale"}
        ],
        "settlements":[
            {"id":"R1","document_id":"I","date":"2026-10-05","amount":"40","evidence":"Partial receipt"},
            {"id":"B1","document_id":"P","date":"2026-11-03","amount":"20","evidence":"Partial payment"},
            {"id":"R2","document_id":"I","date":"2026-12-23","amount":"60","evidence":"Balance"}
        ],
        "plans":{
            "2026-09-30":{"I":"2026-10-05","P":"2026-11-03"},
            "2026-10-31":{"I":"2026-12-23","P":"2026-11-03"},
            "2026-11-30":{"I":"2026-12-23","P":"2027-01-05","N":"2027-01-01"},
            "2026-12-31":{"P":"2027-01-05","N":"2027-01-01"}
        },
        "controls":{
            "2026-09-30":{"cash":"1000","AR":"110","AP":"70","evidence":"Opening"},
            "2026-10-31":{"cash":"1040","AR":"60","AP":"70","evidence":"October"},
            "2026-11-30":{"cash":"1020","AR":"70","AP":"50","evidence":"November"},
            "2026-12-31":{"cash":"1080","AR":"10","AP":"50","evidence":"December"}
        }
    })
}

#[test]
fn successive_books_do_not_use_later_credits_or_settlements() {
    let periods = quarter_close(&quarter().to_string()).unwrap();
    assert_eq!(periods.len(), 4);
    assert_eq!(periods[0]["known_document_ids"], json!(["I", "P"]));
    assert_eq!(periods[0]["overdue"], json!([]));
    assert_eq!(periods[0]["predicted_month_end_cash"], "1110.00");
    assert_eq!(periods[1]["predicted_month_end_cash"], "970.00");
    assert_eq!(periods[1]["overdue"][0]["days_overdue"], 31);
    assert_eq!(
        periods[1]["customer_book"]["ledger_outstanding"],
        json!({"C":"0","I":"60"})
    );
    assert_eq!(periods[2]["settlement_ids"], json!(["B1", "R1"]));
    assert_eq!(periods[2]["forecast"]["2026-12-23"], "1080.00");
    assert_eq!(periods[3]["supplier_book"]["payment_total"], "50");
    assert_eq!(periods[3]["forecast_horizon"], "2027-01-31");
    assert_eq!(periods[3]["predicted_month_end_cash"], "1040.00");
}

#[test]
fn an_in_period_bill_paid_in_full_cannot_reappear_in_the_plan() {
    let mut doc = quarter();
    doc["entity"] = json!("Fiction");
    doc["documents"].as_array_mut().unwrap().push(json!({
        "id":"L","book":"AP","counterparty":"Supplier","date":"2026-12-01","due_date":"2026-12-09",
        "amount":"30.25","apply_to":"","evidence":"December bill"
    }));
    doc["settlements"].as_array_mut().unwrap().push(json!({
        "id":"L1","document_id":"L","date":"2026-12-09","amount":"30.25","evidence":"December payment"
    }));
    doc["controls"]["2026-12-31"]["cash"] = json!("1049.75");
    let dir = tempfile::tempdir().unwrap();
    let pack = dir.path().join("book.zip");
    let summary = quarter_archive(&doc.to_string(), &pack).unwrap();
    let period = &summary["periods"][3];
    assert_eq!(period["balances"]["equity"], "1009.75");
    assert_eq!(period["supplier_book"]["payment_total"], "50");
    assert_eq!(period["predicted_month_end_cash"], "1009.75");
    let mut zip = ZipArchive::new(fs::File::open(&pack).unwrap()).unwrap();
    assert!(part(&mut zip, "2026-12-31/trial-balance.csv").contains("Fiction,Assets,090,Bank"));
}

#[test]
fn controls_and_plans_must_match_each_month_end() {
    for (path, v) in [
        ("/entity", json!(" =1+2")),
        ("/entity", json!("A\nB")),
        ("/currency", json!("GBP")),
        ("/opening_equity", json!("1039.99")),
        ("/controls", json!({})),
        ("/plans", json!([])),
        ("/controls/2026-10-31/AR", json!("59.99")),
        ("/controls/2026-12-31/AP", json!("50.01")),
        ("/controls/2026-12-31/evidence", json!(" ")),
        ("/plans/2026-12-31/P", json!("2026-12-31")),
        ("/plans/2026-10-31/I", json!("2026-11-31")),
        ("/plans/2026-10-31", json!({"P":"2026-11-03"})),
        (
            "/plans/2026-09-30",
            json!({"I":"2026-10-05","P":"2026-11-03","C":"2026-11-04"}),
        ),
    ] {
        let mut doc = quarter();
        *doc.pointer_mut(path).unwrap() = v;
        assert!(quarter_close(&doc.to_string()).is_err(), "{path}");
    }
    for date in ["2026-12-30", "2027-01-31", "2026-12-32"] {
        let mut input = quarter().to_string();
        input = input.replacen("2026-12-31", date, 1);
        assert!(quarter_close(&input).is_err());
        assert!(quarter_close(&input.replace("2026-12-31", date)).is_err());
    }
}

#[test]
fn credits_and_payments_have_to_belong_to_an_issued_invoice() {
    for (path, v) in [
        ("/documents/0/book", json!("GL")),
        ("/documents/0/id", json!("P")),
        ("/documents/2/apply_to", json!("")),
        ("/documents/2/apply_to", json!("N")),
        ("/documents/2/apply_to", json!("P")),
        ("/documents/2/counterparty", json!("Other")),
        ("/documents/2/amount", json!("-10.01")),
        ("/documents/3/date", json!("2027-01-01")),
        ("/settlements/0/document_id", json!("unknown")),
        ("/settlements/0/document_id", json!("C")),
        ("/settlements/0/date", json!("2026-09-30")),
        ("/settlements/2/id", json!("R1")),
        ("/settlements/2/amount", json!("60.01")),
        ("/settlements/2/evidence", json!("")),
    ] {
        let mut doc = quarter();
        *doc.pointer_mut(path).unwrap() = v;
        assert!(quarter_close(&doc.to_string()).is_err(), "{path}");
    }
}

fn part(archive: &mut ZipArchive<fs::File>, name: &str) -> String {
    let mut contents = String::new();
    archive
        .by_name(name)
        .unwrap()
        .read_to_string(&mut contents)
        .unwrap();
    contents
}

fn check_snapshots(zip: &mut ZipArchive<fs::File>, report: &Value) {
    let opening = part(zip, "2026-09-30/forecast.yaml");
    assert_eq!(
        report["snapshot_sha256"]["2026-09-30"],
        checksum(opening.as_bytes())
    );
    assert!(yaml_serde::from_str::<Value>(&opening).unwrap()["score"].is_null());
    let scored = part(zip, "2026-10-31/previous-scored.yaml");
    assert_eq!(
        yaml_serde::from_str::<Value>(&scored).unwrap()["score"]["actual_signs"]["ending_cash"],
        1
    );
    assert!(part(zip, "2026-11-30/subledger.csv").contains("\"Fiction, \"\"North\"\"\",800,-50"));
    assert!(part(zip, "2026-11-30/trial-balance.csv").contains("Payables,800,20,0,0,50"));
}

#[test]
fn the_archive_retains_original_snapshots_and_separate_scores() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("quarter.json");
    let path = dir.path().join("close.zip");
    let doc = quarter().to_string();
    fs::write(&src, &doc).unwrap();
    let args = [
        "quarter-close",
        src.to_str().unwrap(),
        "--archive",
        path.to_str().unwrap(),
    ];
    let raw = run(&args[..2]);
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&raw.stdout).unwrap(),
        quarter_close(&doc).unwrap()
    );
    let output = run(&args);
    assert!(output.status.success(), "{:?}", output.stderr);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["source_sha256"], checksum(doc.as_bytes()));
    assert_eq!(report["forecast_errors"][0]["error"], "-70.00");
    let mut zip = ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
    assert_eq!(zip.len(), 20);
    assert_eq!(
        serde_json::from_str::<Value>(&part(&mut zip, "quarter.json")).unwrap(),
        report
    );
    check_snapshots(&mut zip, &report);
    drop(zip);
    let original = fs::read(&path).unwrap();
    let refused = run(&args);
    assert_eq!(refused.status.code(), Some(2));
    assert!(refused.stdout.is_empty());
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read_to_string(src).unwrap(), doc);
}

#[test]
fn late_errors_never_leave_a_partial_review_pack() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("quarter.zip");
    let mut doc = quarter();
    assert!(quarter_archive(&doc.to_string(), &path.with_extension("txt")).is_err());
    doc["controls"]["2026-12-31"]["AP"] = json!("49.99");
    assert!(quarter_archive(&doc.to_string(), &path).is_err());
    doc["opening_cash"] = json!("-1080");
    doc["opening_equity"] = json!("-1040");
    for (date, amount) in [
        ("2026-09-30", "-1080"),
        ("2026-10-31", "-1040"),
        ("2026-11-30", "-1060"),
        ("2026-12-31", "-1000"),
    ] {
        doc["controls"][date]["cash"] = json!(amount);
    }
    doc["controls"]["2026-12-31"]["AP"] = json!("50");
    assert!(quarter_close(&doc.to_string()).is_ok());
    let zero = doc
        .to_string()
        .replace("-1080", "-80")
        .replace("-1040", "-40")
        .replace("-1060", "-60")
        .replace("-1000", "0");
    assert!(quarter_close(&zero).is_ok());
    assert!(quarter_archive(&zero, &path).is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn the_last_quarter_with_a_following_month_still_closes() {
    let mut text = quarter().to_string();
    // The same books with their 4 month ends moved to the end of the calendar.
    for (from, to) in [
        ("2027-01-", "9999-12-"),
        ("2026-12-31", "9999-11-30"),
        ("2026-12-", "9999-11-"),
        ("2026-11-", "9999-10-"),
        ("9999-10-30\":{", "9999-10-31\":{"),
        ("2026-10-31", "9999-09-30"),
        ("2026-10-", "9999-09-"),
        ("2026-09-30", "9999-08-31"),
        ("2026-09-", "9999-08-"),
    ] {
        text = text.replace(from, to);
    }
    let periods = quarter_close(&text).unwrap();
    assert_eq!(periods[0]["forecast_horizon"], "9999-09-30");
    assert_eq!(periods[3]["forecast_horizon"], "9999-12-31");
    assert_eq!(periods[3]["predicted_month_end_cash"], "1040.00");
}
