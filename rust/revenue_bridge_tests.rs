use super::run;
use au_fpa_pack::revenue_bridge;
use bigdecimal::BigDecimal;
use serde_json::{Value, json};
use std::fs;

fn sample() -> Value {
    json!({"prior_ledger":"20000","current_ledger":"24150",
        "rows":[{"service":"Maintenance","prior_units":"200","current_units":"220",
            "prior_price":"100","current_price":"110","evidence":"Job register"}]})
}

fn check(doc: &Value, expected: [&str; 4]) -> Value {
    let result = revenue_bridge(&doc.to_string()).unwrap();
    let effects = ["volume", "mix", "price", "residual"];
    let mut total = BigDecimal::from(0);
    for (name, value) in effects.into_iter().zip(expected) {
        assert_eq!(result[name], value);
        total += value.parse::<BigDecimal>().unwrap();
    }
    assert_eq!(
        total,
        result["observed"]
            .as_str()
            .unwrap()
            .parse::<BigDecimal>()
            .unwrap()
    );
    result
}

#[test]
fn ledger_totals_do_not_force_an_explanation() {
    let mut doc = sample();
    let result = check(&doc, ["2000.00", "0.00", "2200.00", "-50.00"]);
    assert_eq!(result["observed"], "4150");
    assert_eq!(result["details"][0]["service"], "Maintenance");
    assert_eq!(result["details"][0]["evidence"], "Job register");
    assert_eq!(result["prior_ledger_difference"], "0.00");
    assert_eq!(result["current_ledger_difference"], "-50.00");
    doc["current_ledger"] = json!("24199.99");
    check(&doc, ["2000.00", "0.00", "2200.00", "-0.01"]);
    doc["prior_ledger"] = json!("19999.99");
    let equal = check(&doc, ["2000.00", "0.00", "2200.00", "0.00"]);
    assert_eq!(equal["prior_ledger_difference"], "-0.01");
    assert_eq!(equal["current_ledger_difference"], "-0.01");
    doc["rows"][0]["current_units"] = json!("0");
    doc["current_ledger"] = json!("0");
    let stopped = check(&doc, ["-20000.00", "0.00", "0.00", "0.01"]);
    assert_eq!(stopped["current_ledger_difference"], "0.00");
    assert_eq!(stopped["observed"], "-19999.99");
}

#[test]
fn mix_preserves_service_order_and_evidence() {
    let data = json!({"prior_ledger":"3000","current_ledger":"2500","rows":[
        {"service":"Maintenance","prior_units":"100","current_units":"120","prior_price":"10","current_price":"11","evidence":"Jobs"},
        {"service":"Repairs","prior_units":"100","current_units":"60","prior_price":"20","current_price":"20","evidence":"Repairs log"}
    ]});
    let result = check(&data, ["-300.00", "-300.00", "120.00", "-20.00"]);
    assert_eq!(result["details"][1]["service"], "Repairs");
    assert_eq!(result["details"][1]["evidence"], "Repairs log");
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("services.json");
    fs::write(&path, data.to_string()).unwrap();
    let args = ["revenue-bridge", path.to_str().unwrap()];
    let output = run(&args);
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        result
    );
    fs::write(&path, r#"{"prior_ledger":"0","prior_ledger":"1"}"#).unwrap();
    let invalid = run(&args);
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
}

#[test]
fn reject_unsupported_evidence_and_ambiguous_amounts() {
    for (field, invalid) in [
        ("/prior_ledger", json!("1.001")),
        ("/current_ledger", json!(2)),
        ("/rows/0/prior_units", json!("0")),
        ("/rows/0/current_units", json!("-2")),
        ("/rows/0/service", json!(" ")),
        ("/rows/0/evidence", Value::Null),
        ("/rows/0/current_price", json!("1234567890123456")),
        ("/rows/0/prior_price", json!("1.0000001")),
        ("/rows", json!([])),
        ("/rows", json!([sample()["rows"][0], sample()["rows"][0]])),
    ] {
        let mut doc = sample();
        *doc.pointer_mut(field).unwrap() = invalid;
        assert!(revenue_bridge(&doc.to_string()).is_err(), "{field}");
    }
}
