use au_fpa_pack::grant_cash;
use serde_json::{Value, json};
use std::fs;

use super::{output_manifest_tests::checksum, run};

fn source() -> Value {
    json!({
        "schema_version":1, "entity":"Example", "currency":"AUD","ledger_end":"2026-06-30",
        "status":"REVIEW", "findings":[{"code":"MISSING_SOURCE_EVIDENCE"}],
        "ledger_total":"310.00", "allocated_total":"300.00", "unallocated_total":"10",
        "funding_movements":[{"grant_id":"G","closing_cash_allocation":"100.00"}],
        "allocation_evidence":[
            {"allocation_id":"A","grant_id":"G","amount":"200.00","cash_allocated":"80",
             "approved":"yes","within_period":"yes","evidence":"Reviewed","source_evidence":"Invoice"},
            {"allocation_id":"B","grant_id":"G","amount":"100","cash_allocated":"0",
             "approved":"yes","within_period":"yes","evidence":"Checked","source_evidence":""}
        ]
    })
}

fn plan() -> Value {
    json!({
        "schema_version":"grant-cash-plan.v1","entity":"Example","currency":"AUD",
        "start":"2026-07-01","end":"2026-09-30","opening_bank":"80.00","general_receipts":"0","general_spend":"0",
        "funds":[{"id":"G","opening_restricted":"0","renewal_date":"2026-12-31","reviewed":true,
                  "allocation_evidence":"Plan","restriction_evidence":"Terms",
                  "expected_receipts":[{"id":"R","date":"2026-09-30","amount":"5000","evidence":"Conditional"}]}],
        "commitment_plans":[
            {"id":"P","allocation_id":"A","date":"2026-07-05","amount":"120","reviewed":true,"evidence":"Decision"}
        ]
    })
}

fn calculate(source: &Value, plan: &Value) -> Result<Value, &'static str> {
    let raw = source.to_string();
    grant_cash(&raw, &checksum(raw.as_bytes()), &plan.to_string())
}

#[test]
fn a_positive_quarter_end_does_not_clear_a_temporary_deficit() {
    let result = calculate(&source(), &plan()).unwrap();
    assert_eq!(result["workpaper_status"], "REVIEW");
    assert_eq!(result["source_findings"], source()["findings"]);
    assert_eq!(result["known_unpaid_allocations"], "220.00");
    assert_eq!(result["planned_commitment_cash"], "120");
    assert_eq!(result["unplanned_commitments"][0]["amount"], "100");
    assert_eq!(result["forecast"]["status"], "RECONCILED");
    assert_eq!(result["forecast"]["closing_cash"], "4960.00");
    let cash = &result["liquidity"];
    assert_eq!(cash["first_shortfall_date"], "2026-07-05");
    assert_eq!(cash["minimum_available_cash"], "-40.00");
    assert_eq!(cash["minimum_fund_balances"]["G"], "-120");
    assert_eq!(cash["timeline"][1]["underfunded_grants"], json!(["G"]));
    let mut rich = plan();
    rich["opening_bank"] = json!("10000");
    let funded = calculate(&source(), &rich).unwrap();
    assert_eq!(funded["liquidity"]["status"], "SHORTFALL");
    assert_eq!(funded["liquidity"]["minimum_bank_cash"], "9880");
}

#[test]
fn same_day_netting_and_general_cash_use_actual_dates() {
    let mut input = plan();
    input["funds"][0]["expected_receipts"][0]["date"] = json!("2026-07-05");
    let steady = calculate(&source(), &input).unwrap();
    assert_eq!(steady["liquidity"]["status"], "NO_SHORTFALL");
    assert!(steady["liquidity"]["first_shortfall_date"].is_null());
    assert_eq!(steady["liquidity"]["timeline"][2]["date"], "2026-09-30");
    input["general_spend"] = json!("80.01");
    input["general_receipts"] = json!("80.01");
    assert!(calculate(&source(), &input).is_err());
    input["general_cash_plan"] = json!([
        {"id":"1","date":"2026-07-01","kind":"payment","amount":"80.01","evidence":"Spend"},
        {"id":"2","date":"2026-07-02","kind":"receipt","amount":"80.01","evidence":"Receipt"}
    ]);
    let report = calculate(&source(), &input).unwrap();
    assert_eq!(report["liquidity"]["timeline"][0]["basis"], "opening");
    assert_eq!(report["liquidity"]["timeline"][1]["basis"], "end_of_day");
    assert_eq!(report["liquidity"]["first_shortfall_date"], "2026-07-01");
    assert_eq!(report["liquidity"]["minimum_bank_cash"], "-0.01");
    input["general_cash_plan"][1]["kind"] = json!("provisional");
    assert!(calculate(&source(), &input).is_err());
}

#[test]
fn grant_plans_refuse_unreviewed_out_of_period_or_missing_coverage() {
    for (path, value) in [
        ("/schema_version", json!("plan")),
        ("/entity", json!("Other")),
        ("/currency", json!("USD")),
        ("/start", json!("2026-07-02")),
        ("/end", json!("2026-06-30")),
        ("/funds", json!([])),
        ("/funds/0/opening_restricted", json!("100.01")),
        ("/funds/0/reviewed", json!(false)),
        ("/funds/0/expected_receipts/0/date", json!("2026-10-01")),
        ("/funds/0/expected_receipts/0/amount", json!("0")),
        ("/commitment_plans/0/allocation_id", json!("B")),
        ("/commitment_plans/0/amount", json!("120.01")),
        ("/commitment_plans/0/reviewed", json!(false)),
        ("/commitment_plans/0/evidence", json!(" ")),
        ("/commitment_plans", json!([])),
        (
            "/commitment_plans",
            json!([plan()["commitment_plans"][0], plan()["commitment_plans"][0]]),
        ),
    ] {
        let mut doc = plan();
        *doc.pointer_mut(path).unwrap() = value;
        assert!(calculate(&source(), &doc).is_err(), "{path}");
    }
}

#[test]
fn reviewed_cash_cannot_override_a_source_mismatch() {
    let src = source();
    let movement = &src["funding_movements"][0];
    let allocation = &src["allocation_evidence"][0];
    for (path, value) in [
        ("/ledger_total", json!("310.01")),
        ("/ledger_end", json!("2026-06-29")),
        ("/status", json!("APPROVED")),
        ("/currency", json!("USD")),
        ("/allocation_evidence/0/cash_allocated", json!("200.01")),
        ("/allocation_evidence/0/grant_id", json!("unknown")),
        ("/allocation_evidence/0/approved", json!("no")),
        ("/allocation_evidence/0/within_period", json!("no")),
        ("/allocation_evidence", json!([allocation])),
        ("/allocation_evidence/1/amount", json!("100.01")),
        ("/allocation_evidence", json!([allocation, allocation])),
        ("/funding_movements", json!([movement, movement])),
    ] {
        let mut doc = src.clone();
        *doc.pointer_mut(path).unwrap() = value;
        assert!(calculate(&doc, &plan()).is_err(), "{path}");
    }
}

#[test]
fn grant_command_binds_both_files_and_rejects_a_stale_digest() {
    let dir = tempfile::tempdir().unwrap();
    let workpaper = dir.path().join("grant.json");
    let input = dir.path().join("plan.json");
    let content = source().to_string();
    let digest = checksum(content.as_bytes());
    let decision = plan().to_string();
    fs::write(&workpaper, &content).unwrap();
    fs::write(&input, &decision).unwrap();
    let args = [
        "grant-cash",
        workpaper.to_str().unwrap(),
        "--workpaper-sha256",
        &digest,
        "--plan",
        input.to_str().unwrap(),
    ];
    let result = run(&args);
    let receipt: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(result.status.success());
    assert_eq!(receipt["plan_sha256"], checksum(decision.as_bytes()));
    assert_eq!(receipt["workpaper_sha256"], digest);
    fs::write(&workpaper, content + "\n").unwrap();
    for input in [&args[..], &args[..4]] {
        let refusal = run(input);
        assert_eq!(refusal.status.code(), Some(2));
        assert!(refusal.stdout.is_empty());
    }
}
