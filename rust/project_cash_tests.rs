use au_fpa_pack::project_cash;
use serde_json::{Value, json};
use std::fs;

use super::run;

const HEADER: &str = "id,date,receipt,payment,evidence\r\n";
const CSV: &str = "id,date,receipt,payment,evidence\r\n\
101,2026-10-01,145500,0,\"Certificate, less retention\"\r\n\
002,2026-12-30,0,440000,Costs\r\n\
003,2026-12-31,49500,0,Conditional retention\r\n";

fn evidence(csv: &str) -> Value {
    json!({
        "currency":"AUD", "contract_id":"Project", "as_at":"2026-09-30",
        "cash_to_date":"-140000", "cash_assumptions_sha256":super::output_manifest_tests::checksum(csv.as_bytes())
    })
}

#[test]
fn day_91_is_in_the_forecast_and_day_92_is_outside_it() {
    let pack = tempfile::tempdir().unwrap();
    let workpaper = pack.path().join("job-to-cash.json");
    let csv = pack.path().join("cash-assumptions.csv");
    fs::write(&workpaper, evidence(CSV).to_string()).unwrap();
    fs::write(&csv, CSV).unwrap();
    let args = &["project-cash", pack.path().to_str().unwrap()];
    let reply = run(args);
    assert!(reply.status.success(), "{:?}", reply.stderr);
    let report: Value = serde_json::from_slice(&reply.stdout).unwrap();
    assert_eq!(report["start"], "2026-10-01");
    assert_eq!(report["weeks"].as_array().unwrap().len(), 13);
    assert_eq!(report["weeks"][0]["ending_cash"], 5500.0);
    assert_eq!(report["weeks"][12]["ending_cash"], -434500.0);
    assert_eq!(
        report["outside_horizon"],
        json!([{
            "id":"003","date":"2026-12-31","receipt":49500.0,"payment":0.0
        }])
    );
    fs::write(csv, CSV.replace("145500", "145501")).unwrap();
    let refusal = run(args);
    assert_eq!(refusal.status.code(), Some(2));
    assert!(refusal.stdout.is_empty());
    assert!(
        String::from_utf8(refusal.stderr)
            .unwrap()
            .contains("does not match")
    );
}

#[test]
fn projection_preserves_ids_and_resolves_columns_by_name() {
    let csv = "date,id,evidence,payment,receipt\n2026-10-07,01,payment,0.02,0\n\
               2026-10-08,1,receipt,0,1.21\n2026-12-15,02,zero,0,0\n";
    let report = project_cash(&evidence(csv).to_string(), csv).unwrap();
    assert_eq!(report["weeks"][0]["disbursements"], 0.02);
    assert_eq!(report["weeks"][1]["receipts"], 1.21);
    assert_eq!(report["outside_horizon"], json!([]));
}

#[test]
fn a_matching_digest_does_not_clear_invalid_cash_assumptions() {
    for csv in [
        "",
        "id,date,receipt,payment,evidence,extra\n",
        "date,date",
        "id,id,receipt,payment,evidence",
        "id,date,receipt,payment,evidence\n\"unfinished",
    ] {
        assert!(project_cash(&evidence(csv).to_string(), csv).is_err());
    }
    for row in [
        "1,2026-10-15,0,1",
        "1,2026-10-01,1,1,both",
        "1,2026-10-01,0,-1,negative",
        "1,2026-09-30,1,0,old",
        "1,2026-10-01,0,1, ",
        "1,2026-10-01,NaN,0,bad",
        "1,2026-10-01,999999999999999.99,0,loss",
        " ,2026-10-01,1,0,blank",
        "1,2026-10-01,1,0,good\n1,2026-12-31,0,5,duplicate",
    ] {
        let csv = format!("{HEADER}{row}\n");
        assert!(
            project_cash(&evidence(&csv).to_string(), &csv).is_err(),
            "{row}"
        );
    }
    for (key, value) in [
        ("currency", "USD"),
        ("cash_to_date", "NaN"),
        ("contract_id", ""),
    ] {
        let mut doc = evidence(CSV);
        doc[key] = json!(value);
        assert!(project_cash(&doc.to_string(), CSV).is_err());
    }
    let mut doc = evidence(CSV);
    doc["as_at"] = json!("9999-12-31");
    assert_eq!(
        project_cash(&doc.to_string(), CSV).unwrap_err(),
        "window_start outside calendar"
    );
}
