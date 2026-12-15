use super::*;
use serde_json::json;

const MODEL: &str = include_str!("model.yaml");

fn input(text: &str) -> MonthlyTable {
    yaml_serde::from_str(text).unwrap()
}

#[test]
fn reusable_model_starts_every_run_at_the_opening_balances() {
    let model = load_config(MODEL).unwrap();
    let first = model.schedules().unwrap();
    let cash = model.cashflow().unwrap();
    assert_eq!(first.debt["2026-07"]["principal"].as_f64(), Some(100.0));
    assert_eq!(first.debt["2026-08"]["principal"].as_f64(), Some(50.0));
    for _ in 0..2 {
        assert_eq!(first.revenue, model.revenue().unwrap());
        assert_eq!(first.cogs, model.cogs(&first.revenue).unwrap());
        assert_eq!(first.opex, model.opex(&first.revenue).unwrap());
        assert_eq!(first.debt, model.debt().unwrap());
        assert_eq!(
            first.working_capital,
            model.working_capital(&first.revenue, &first.cogs).unwrap()
        );
        assert_eq!(cash, model.cashflow().unwrap());
        assert_eq!(first.debt, model.schedules().unwrap().debt);
    }
}

#[test]
fn external_figures_cannot_replace_the_loaded_model() {
    let model = load_config(MODEL).unwrap();
    let original = model.revenue().unwrap();
    let sales = input("2030-01: {Sales: 500, total: 800}");
    let costs = model.cogs(&sales).unwrap();
    assert_eq!(costs, cogs_from_config(MODEL, &sales).unwrap());
    assert_eq!(model.opex(&sales), opex_from_config(MODEL, &sales));
    assert_eq!(
        model.working_capital(&sales, &costs),
        working_capital_from_config(MODEL, &sales, &costs)
    );
    let wrong = input("2030-01: {Sales: nope}");
    assert!(model.cogs(&wrong).is_err());
    assert!(model.opex(&wrong).is_err());
    assert!(model.working_capital(&original, &costs).is_err());
    assert_eq!(original, model.revenue().unwrap());
    assert_eq!(model.cashflow(), crate::cashflow_from_config(MODEL));
}

#[test]
fn loaded_config_resolves_merges_and_rejects_ambiguous_keys() {
    let inherited = MODEL.replace("tax_rate: 0.25", "<<: {tax_rate: 0.25}");
    let cash = crate::cashflow_from_config(MODEL).unwrap();
    assert_eq!(load_config(&inherited).unwrap().cashflow().unwrap(), cash);
    let merged = MODEL.replace("tax_rate: 0.25", "<<: {tax_rate: 0.75}\ntax_rate: 0.25");
    let model = load_config(&merged).unwrap();
    assert_eq!(model.cashflow().unwrap(), cash);
    for invalid in [
        merged.replace("<<:", "'<<':"),
        format!("{MODEL}tax_rate: 0.5\n"),
        MODEL.replace("tax_rate: 0.25", "tax_rate: !custom 0.25"),
        MODEL.replace("2026-07", "9999-12"),
        MODEL.replace("annual_revenue: 14400", "annual_revenue: .nan"),
    ] {
        assert!(load_config(&invalid).is_err());
    }
}

#[test]
fn separate_schedules_reproduce_the_combined_projection_across_years() {
    let mut cfg: serde_json::Value = yaml_serde::from_str(MODEL).unwrap();
    cfg["horizon_months"] = json!(25);
    cfg["channels"][0]["growth_rate"] = json!(0.125);
    cfg["channels"][0]["seasonality"] = json!([2, 1, 1, 1, 1, 1, 1, 2, 1, 1, 3, 1]);
    let cfg = cfg.to_string();
    let model = load_config(&cfg).unwrap();
    assert_eq!(model.cashflow(), crate::cashflow_from_config(&cfg));
    let combined = schedules_from_config(&cfg).unwrap();
    assert_eq!(model.revenue().unwrap(), combined.revenue);
    let sales = revenue_from_config(&cfg).unwrap();
    let costs = cogs_from_config(&cfg, &sales).unwrap();
    assert_eq!(sales, combined.revenue);
    assert_eq!(costs, combined.cogs);
    assert_eq!(opex_from_config(&cfg, &sales).unwrap(), combined.opex);
    assert_eq!(debt_from_config(&cfg).unwrap(), combined.debt);
    assert_eq!(
        working_capital_from_config(&cfg, &sales, &costs).unwrap(),
        combined.working_capital
    );
}

#[test]
fn external_rows_drive_each_schedule_independently() {
    let sales = input("2030-01: {Sales: 500, total: 800, notes: carry}");
    let costs = input("2030-01: {total: 300}");
    let cogs = cogs_from_config(MODEL, &sales).unwrap();
    assert_eq!(cogs.len(), 1);
    assert_eq!(cogs["2030-01"]["total"].as_f64(), Some(200.0));
    let opex = opex_from_config(MODEL, &sales).unwrap();
    assert_eq!(opex["2030-01"]["total"].as_f64(), Some(380.0));
    let wc = working_capital_from_config(MODEL, &sales, &costs).unwrap();
    assert_eq!(wc["2030-01"]["ar"].as_f64(), Some(400.0));
    assert_eq!(wc["2030-01"]["ap"].as_f64(), Some(150.0));
    assert_eq!(wc["2030-01"]["wc_cash_impact"].as_f64(), Some(-250.0));
}

#[test]
fn collection_lags_bad_debts_and_replenishment_follow_the_supplied_rows() {
    let mut cfg: serde_json::Value = yaml_serde::from_str(MODEL).unwrap();
    cfg["working_capital"] = json!({
        "collection_profile":[0.25,0.5], "bad_debt_share":0.25, "write_off_after_months":1,
        "dpo_days":0, "dio_days":0, "inventory_basis":"replenishment"
    });
    cfg["opening_balances"] = json!({"inventory":90});
    // A collection lag advances once per supplied row, even across a gap.
    let sales = input("2027-03: {total: 120}\n2027-01: {total: 200}");
    let costs = input("2027-01: {total: 80}\n2027-03: {total: 50}");
    let wc = working_capital_from_config(&cfg.to_string(), &sales, &costs).unwrap();
    assert_eq!(wc["2027-01"]["purchases"].as_f64(), Some(0.0));
    let second = &wc["2027-03"];
    assert_eq!(second["receipts"].as_f64(), Some(130.0));
    assert_eq!(second["bad_debts"].as_f64(), Some(30.0));
    assert_eq!(second["write_offs"].as_f64(), Some(50.0));
    assert_eq!(second["purchases"].as_f64(), Some(40.0));
}

#[test]
fn external_schedules_validate_the_entity_without_materialising_its_months() {
    let cfg = MODEL.replace("2026-07", "9999-12");
    let sales = input("2026-07: {Sales: 200, total: 200}");
    assert!(revenue_from_config(&cfg).is_err());
    assert!(debt_from_config(&cfg).is_err());
    let costs = cogs_from_config(&cfg, &sales).unwrap();
    assert!(opex_from_config(&cfg, &sales).is_ok());
    assert!(working_capital_from_config(&cfg, &sales, &costs).is_ok());
    for invalid in [
        cfg.replace("9999-12", "2026-00"),
        cfg.replace("horizon_months: 3", "horizon_months: 0"),
        cfg.replace("tax_rate: 0.25", "tax_rate: 1.25"),
    ] {
        assert!(cogs_from_config(&invalid, &sales).is_err());
        assert!(opex_from_config(&invalid, &sales).is_err());
        assert!(working_capital_from_config(&invalid, &sales, &costs).is_err());
    }
}

#[test]
fn tax_payments_are_checked_against_the_configured_months() {
    let sales = input("2030-01: {Sales: 80}");
    for (month, valid) in [
        ("2026-06", false),
        ("2026-07", true),
        ("2026-09", true),
        ("2026-10", false),
        ("2026-7", false),
        ("2026-07-01", false),
        ("2026-00", false),
        (" 2026-07", false),
        ("2026-07 ", false),
        ("invalid", false),
    ] {
        let cfg = format!("{MODEL}\nincome_tax:\n  payments:\n    '{month}': 10\n");
        assert_eq!(cogs_from_config(&cfg, &sales).is_ok(), valid, "{month}");
        assert_eq!(schedules_from_config(&cfg).is_ok(), valid, "{month}");
    }
}

#[test]
fn a_component_does_not_require_inputs_for_another_component() {
    let mut cfg: serde_json::Value = yaml_serde::from_str(MODEL).unwrap();
    cfg["working_capital"]["dso_days"] = json!(60);
    cfg["opex"].as_array_mut().unwrap().pop();
    cfg["debt"] = json!([]);
    let cfg = cfg.to_string();
    assert!(schedules_from_config(&cfg).is_err());
    assert_eq!(revenue_from_config(&cfg).unwrap().len(), 3);
    let debt = debt_from_config(&cfg).unwrap();
    assert_eq!(debt["2026-07"]["principal"].as_f64(), Some(0.0));
    let fixed = opex_from_config(&cfg, &input("2026-01: {}")).unwrap();
    assert_eq!(fixed["2026-01"]["total"].as_f64(), Some(300.0));
    let one = input("2026-01: {total: 30}");
    let err = working_capital_from_config(&cfg, &one, &one).unwrap_err();
    assert!(
        err.contains("2026-01") && err.contains("customer receipts"),
        "{err}"
    );
}

#[test]
fn reject_misaligned_months_and_invalid_numeric_inputs_before_returning_a_table() {
    let sales = input("2026-01: {Sales: 1, total: 1}\n2026-02: {Sales: 2, total: 2}");
    let other = input("2026-01: {total: 1}\n2026-03: {total: 1}");
    assert!(
        working_capital_from_config(MODEL, &sales, &other)
            .unwrap_err()
            .contains("same months")
    );
    assert!(
        cogs_from_config(MODEL, &other)
            .unwrap_err()
            .contains("Sales")
    );
    for literal in ["true", "null", ".inf", ".nan", "'7'"] {
        let bad = input(&format!(
            "2026-01: {{Sales: 1, total: 1}}\n2026-02: {{Sales: {literal}, total: {literal}}}"
        ));
        assert!(
            cogs_from_config(MODEL, &bad)
                .unwrap_err()
                .contains("2026-02")
        );
        assert!(opex_from_config(MODEL, &bad).is_err());
        assert!(working_capital_from_config(MODEL, &bad, &sales).is_err());
        assert!(working_capital_from_config(MODEL, &sales, &bad).is_err());
    }
    let bad = input("2026-13: {Sales: 1, total: 1}");
    assert!(cogs_from_config(MODEL, &bad).is_err());
    assert!(opex_from_config(MODEL, &bad).is_err());
    assert!(working_capital_from_config(MODEL, &bad, &bad).is_err());
}
