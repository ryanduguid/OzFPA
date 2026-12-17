use au_fpa_pack::{invoice_cash, restricted_cash, supplier_cash};
use serde_json::{Value, json};
use std::fs;

use super::run;

fn invoice() -> Value {
    json!({
        "cutoff": "2026-06-30", "control_balance": "72.14",
        "invoices": [
            {"id":"I","original":"110.20","settled":"30.01","outstanding":"80.19",
             "due_date":"2026-06-28","expected_date":"2026-07-01","disputed":"0.19",
             "apply_to":"","evidence":"Invoice and receipt"},
            {"id":"C","original":"-8.05","settled":"0","outstanding":"-8.05",
             "due_date":"2026-06-30","expected_date":"2026-07-02","disputed":"0",
             "apply_to":"I","evidence":"Credit note"}
        ]
    })
}

fn supplier() -> Value {
    let mut doc = invoice();
    doc["schema_version"] = json!("supplier-cash.v1");
    doc["entity"] = json!("Example");
    doc["currency"] = json!("AUD");
    for row in doc["invoices"].as_array_mut().unwrap() {
        row["supplier_id"] = json!("Trade");
    }
    doc["payment_plan"] = json!([
        {"id":"A","invoice_id":"I","date":"2026-07-01","amount":"32.09","approved":true,"evidence":"Part one"},
        {"id":"B","invoice_id":"I","date":"2026-07-10","amount":"40.05","approved":true,"evidence":"Part two"}
    ]);
    doc
}

fn restricted() -> Value {
    json!({
        "currency":"AUD","opening_cash":"80.20","general_receipts":"1.98","general_spend":"12",
        "funds":[{"id":"Fund","opening_restricted":"70.19","receipts":"12.04","spend":"4.03",
                  "renewal_date":"2026-12-31","restriction_evidence":"Terms","allocation_evidence":"Plan"}]
    })
}

fn refuses(doc: &Value, changes: &[(&str, Value)], check: fn(&str) -> Result<Value, &'static str>) {
    for (path, value) in changes {
        let mut bad = doc.clone();
        *bad.pointer_mut(path).unwrap() = value.clone();
        assert!(
            check(&bad.to_string()).is_err(),
            "accepted {path} = {value}"
        );
    }
}

#[test]
fn receivables_preserve_ledger_signs_and_only_net_linked_cash() {
    let mut doc = invoice();
    let result = invoice_cash(&doc.to_string()).unwrap();
    assert_eq!(
        result["ledger_outstanding"],
        json!({"I":"80.19","C":"-8.05"})
    );
    assert_eq!(
        result["cash"],
        json!([{"invoice_id":"I","expected_date":"2026-07-01",
        "amount":"72.14","disputed":"0.19","evidence":"Invoice and receipt"}])
    );
    doc["invoices"][1]["apply_to"] = json!("");
    let cash = &invoice_cash(&doc.to_string()).unwrap()["cash"];
    assert_eq!(cash[0]["amount"], "80.19");
    assert_eq!(cash[1]["amount"], "-8.05");
}

#[test]
fn credits_must_leave_the_disputed_amount_visible() {
    let mut doc = invoice();
    for amount in ["80.19", "72.15"] {
        doc["invoices"][0]["disputed"] = json!(amount);
        assert!(invoice_cash(&doc.to_string()).is_err());
    }
    doc["invoices"][0]["disputed"] = json!("72.14");
    assert_eq!(
        invoice_cash(&doc.to_string()).unwrap()["cash"][0]["disputed"],
        "72.14"
    );
    doc["invoices"][1]["disputed"] = json!("0.01");
    assert!(invoice_cash(&doc.to_string()).is_err());
    doc["invoices"][1]["disputed"] = json!("0");
    doc["invoices"][1]["original"] = json!("-80.19");
    doc["invoices"][1]["outstanding"] = json!("-80.19");
    doc["control_balance"] = json!("0");
    assert!(invoice_cash(&doc.to_string()).is_err());
    doc["invoices"][0]["disputed"] = json!("0");
    assert_eq!(invoice_cash(&doc.to_string()).unwrap()["cash"], json!([]));
}

#[test]
fn books_reject_unexplained_cents_wrong_signs_and_stale_dates() {
    let mut doc = invoice();
    refuses(
        &doc,
        &[
            ("/control_balance", json!("72.13")),
            ("/control_balance", json!("-.2")),
            ("/invoices/0/settled", json!("30")),
            ("/invoices/0/due_date", json!("2026-02-29")),
            ("/invoices/0/expected_date", json!("2026-06-30")),
            ("/invoices/0/disputed", json!("80.20")),
            ("/invoices/0/evidence", json!(" ")),
            ("/invoices/0/apply_to", json!("I")),
            ("/invoices/1/id", json!("I")),
            ("/invoices/1/apply_to", json!("missing")),
            ("/invoices/1/apply_to", json!(null)),
            ("/invoices/1/original", json!(-8.05)),
            ("/invoices", json!({})),
            ("/invoices/0", json!({})),
        ],
        invoice_cash,
    );
    for v in [
        "+72.14",
        "72.140",
        "1e2",
        "1000000000000000",
        "72.",
        "",
        "72.１４",
        "NaN",
    ] {
        assert!(invoice_cash(&doc.to_string().replace("72.14", v)).is_err());
    }
    doc["invoices"][0]["original"] = json!("80.18");
    doc["invoices"][0]["settled"] = json!("-0.01");
    assert!(invoice_cash(&doc.to_string()).unwrap_err().contains("sign"));
    doc["invoices"][0]["original"] = json!("110.20");
    doc["invoices"][0]["settled"] = json!("110.20");
    doc["invoices"][0]["outstanding"] = json!("0.00");
    doc["invoices"][0]["disputed"] = json!("0");
    doc["control_balance"] = json!("-8.05");
    assert!(
        invoice_cash(&doc.to_string())
            .unwrap_err()
            .contains("exceed")
    );
}

#[test]
fn proposed_payments_cover_each_invoice_and_cannot_cross_suppliers() {
    let mut doc = supplier();
    let result = supplier_cash(&doc.to_string()).unwrap();
    assert_eq!(result["payment_total"], "72.14");
    assert_eq!(result["payments"][1]["supplier_id"], "Trade");
    assert_eq!(result["invoice_evidence"], doc["invoices"]);
    refuses(
        &doc,
        &[
            ("/schema_version", json!("old")),
            ("/currency", json!("NZD")),
            ("/entity", json!("")),
            ("/invoices/1/supplier_id", json!("Other")),
            ("/invoices/0/disputed", json!("72.15")),
            ("/invoices/1/apply_to", json!("")),
            ("/payment_plan/1/date", json!("2026-06-30")),
            ("/payment_plan/0/approved", json!("true")),
            ("/payment_plan/1/id", json!("A")),
            ("/payment_plan/1/invoice_id", json!("C")),
            ("/payment_plan/0/amount", json!("0")),
            ("/payment_plan/1/amount", json!("40.06")),
            ("/payment_plan/0/evidence", json!("")),
            ("/payment_plan", json!([])),
        ],
        supplier_cash,
    );
    doc["invoices"][1]["apply_to"] = json!("");
    doc["payment_plan"][1]["amount"] = json!("48.10");
    assert!(
        supplier_cash(&doc.to_string())
            .unwrap_err()
            .contains("Unallocated")
    );
    doc["invoices"] = json!([]);
    doc["control_balance"] = json!("0");
    assert!(
        supplier_cash(&doc.to_string())
            .unwrap_err()
            .contains("non-empty")
    );
}

#[test]
fn ring_fenced_cash_cannot_mask_a_one_cent_shortfall() {
    let mut doc = restricted();
    let result = restricted_cash(&doc.to_string()).unwrap();
    assert_eq!(result["status"], "SHORTFALL");
    assert_eq!(result["restricted_allocation"], "78.20");
    assert_eq!(result["available_under_assumptions"], "-0.01");
    doc["general_receipts"] = json!("1.99");
    assert_eq!(
        restricted_cash(&doc.to_string()).unwrap()["status"],
        "RECONCILED"
    );
    let fund = &doc["funds"][0];
    refuses(
        &doc,
        &[
            ("/currency", json!("USD")),
            ("/funds", json!([fund, fund])),
            ("/funds/0/spend", json!("82.24")),
            ("/funds/0/opening_restricted", json!("80.21")),
            ("/funds/0/allocation_evidence", json!("")),
            ("/funds/0/restriction_evidence", json!(null)),
            ("/funds/0/renewal_date", json!("2026-12-32")),
            ("/general_spend", json!("-0.01")),
        ],
        restricted_cash,
    );
}

#[test]
fn cash_options_are_checked_before_opening_an_input() {
    for args in [
        &["cash13-decisions", "missing.yaml"][..],
        &["opening-buffer", "missing.yaml", "--scenarios", "0"],
        &["quarter-close", "missing.json", "--output", "pack.zip"],
        &["grant-cash", "missing.json", "--plan", "plan.json"],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(str::from_utf8(&output.stderr).unwrap().contains("Usage:"));
    }
}

#[test]
fn commands_read_the_original_bytes_and_never_emit_a_partial_plan() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("input.json");
    let path = file.to_str().unwrap();
    for (name, input) in [
        ("invoice-cash", invoice()),
        ("restricted-cash", restricted()),
        ("supplier-cash", supplier()),
    ] {
        let bytes = input.to_string();
        fs::write(&file, &bytes).unwrap();
        let output = run(&[name, path]);
        assert!(output.status.success(), "{:?}", output.stderr);
        assert_eq!(fs::read_to_string(&file).unwrap(), bytes);
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        if name == "supplier-cash" {
            assert_eq!(
                result["source_sha256"],
                super::output_manifest_tests::checksum(bytes.as_bytes())
            );
        }
        let duplicated = input
            .to_string()
            .replacen("\"id\":", "\"id\":\"extra\",\"id\":", 1);
        fs::write(&file, duplicated).unwrap();
        let bad = run(&[name, path]);
        assert_eq!(bad.status.code(), Some(2));
        assert!(bad.stdout.is_empty());
        assert!(
            String::from_utf8(bad.stderr)
                .unwrap()
                .contains("unique keys")
        );
    }
}
