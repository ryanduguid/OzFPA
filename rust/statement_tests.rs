use au_fpa_pack::{MonthlyTable, bas_schedule, monthly_settlement, three_way_from_config};
use serde_json::{Value, json};

const EXAMPLE: &str = include_str!("statements.yaml");
const SETTLEMENT: &str = include_str!("settlement.yaml");
const BAS: &str = include_str!("bas.yaml");

fn example() -> Value {
    yaml_serde::from_str(EXAMPLE).unwrap()
}

fn amount(table: &MonthlyTable, month: &str, line: &str) -> f64 {
    table[month][line].as_f64().unwrap()
}

fn reject(doc: &Value, reason: &str) {
    let error = three_way_from_config(&doc.to_string()).unwrap_err();
    assert!(error.contains(reason), "{error}");
}

#[test]
fn three_statements_share_cash_and_roll_equity_by_profit() {
    let result = three_way_from_config(EXAMPLE).unwrap();
    let sheet = &result.balance_sheet;
    let flow = &result.cash_flow;
    let pnl = &result.profit_and_loss;
    assert_eq!(sheet.len(), 6);
    assert_eq!(amount(sheet, "2026-06", "paygw_payable"), 30.0);
    assert_eq!(amount(sheet, "2026-06", "equity"), 1020.0);
    let july = "2026-07";
    assert_eq!(amount(pnl, july, "payroll"), 200.0);
    assert_eq!(amount(pnl, july, "net_income"), 382.5);
    assert_eq!(amount(flow, july, "payroll_unpaid"), -10.0);
    assert_eq!(amount(flow, july, "income_tax_unpaid"), 127.5);
    assert_eq!(amount(flow, july, "gst"), -16.0);
    assert_eq!(amount(flow, july, "closing_cash"), 1114.0);
    assert_eq!(amount(sheet, july, "receivables"), 660.0);
    assert_eq!(amount(sheet, july, "super_payable"), 20.0);
    assert_eq!(amount(sheet, "2026-08", "super_payable"), 0.0);
    assert_eq!(amount(sheet, "2026-09", "gst_payable"), 210.0);
    assert_eq!(amount(flow, "2026-10", "gst"), -140.0);
    let mut previous = "2026-06";
    for key in flow.keys() {
        assert!(amount(sheet, key, "check_balance").abs() < 1e-9);
        let start = amount(sheet, previous, "cash");
        assert_eq!(amount(flow, key, "opening_cash"), start);
        assert_eq!(
            amount(flow, key, "closing_cash"),
            start + amount(flow, key, "change_in_cash")
        );
        assert_eq!(
            amount(sheet, key, "cash"),
            amount(flow, key, "closing_cash")
        );
        assert_eq!(
            amount(sheet, key, "equity"),
            amount(sheet, previous, "equity") + amount(pnl, key, "net_income")
        );
        previous = key;
    }
}

#[test]
fn no_layers_and_collection_profile_with_payroll_keep_their_own_columns() {
    let mut doc = example();
    doc["gst"] = Value::Null;
    doc["entity"]["opening_balances"]["gst_payable"] = json!(0);
    doc["entity"]["working_capital"] = json!({
        "collection_profile":[0.25,0.625],"bad_debt_share":0.125,"write_off_after_months":1,
        "dpo_days":0,"dio_days":0,"inventory_basis":"replenishment"
    });
    let result = three_way_from_config(&doc.to_string()).unwrap();
    assert_eq!(
        amount(&result.profit_and_loss, "2026-07", "bad_debts"),
        150.0
    );
    assert_eq!(
        amount(&result.cash_flow, "2026-07", "operating_cash_flow"),
        -390.0
    );
    let base: Value = yaml_serde::from_str(include_str!("model.yaml")).unwrap();
    let plain = three_way_from_config(&json!({"entity":base}).to_string()).unwrap();
    assert!(!plain.profit_and_loss["2026-07"].contains_key("payroll"));
    assert_eq!(amount(&plain.balance_sheet, "2026-09", "debt"), 200.0);
    assert_eq!(amount(&plain.cash_flow, "2026-07", "closing_cash"), 745.625);
}

#[test]
fn no_assumed_settlement_outside_the_forecast() {
    let doc = EXAMPLE
        .replace("horizon_months: 5", "horizon_months: 1")
        .replace("quarterly", "monthly");
    let doc = doc.replace("2026-09: 100", "2026-07: 100");
    let result = three_way_from_config(&doc).unwrap();
    assert_eq!(
        amount(&result.balance_sheet, "2026-07", "super_payable"),
        20.0
    );
    assert_eq!(
        amount(&result.balance_sheet, "2026-07", "gst_payable"),
        70.0
    );
}

#[test]
fn refuse_unsupported_combinations_and_unreconciled_statements() {
    let mut doc = example();
    doc["gst"] = Value::Null;
    reject(&doc, "opening GST");
    doc = example();
    doc["entity"]["working_capital"] = json!({
        "collection_profile":[0.8],"bad_debt_share":0.2,"write_off_after_months":1,
        "dpo_days":0,"dio_days":0
    });
    reject(&doc, "GST on bad debts");
    doc = example();
    doc["entity"]["da_monthly"] = json!(50);
    reject(&doc, "2026-10: D&A");
    doc = example();
    doc["entity"]["opening_balances"]["cash"] = json!(1e20);
    reject(&doc, "total assets");
    let mut entity: Value = yaml_serde::from_str(include_str!("model.yaml")).unwrap();
    entity["start_month"] = json!("0001-01");
    reject(&json!({"entity":entity}), "opening balance sheet");
}

#[test]
fn payroll_uses_obligation_and_cash_dates_and_checks_the_event() {
    let pay = monthly_settlement(SETTLEMENT).unwrap();
    assert_eq!(amount(&pay, "2026-07", "super_guarantee_obligations"), 20.0);
    assert_eq!(amount(&pay, "2026-07", "super_guarantee_closing"), 20.0);
    assert_eq!(amount(&pay, "2026-08", "total_cash"), 20.0);
    assert_eq!(amount(&pay, "2026-08", "super_guarantee_closing"), 0.0);
    for (old, new) in [
        ("super_guarantee", "bonus"),
        ("2026-07\n    obligation", "July\n    obligation"),
        ("2026-08-07", "2026-07-30"),
        ("2026-08-10", "2026-06-10"),
        ("amount: 20", "amount: -1"),
        ("2026-08-07", "2026-08-32"),
    ] {
        assert!(
            monthly_settlement(&SETTLEMENT.replace(old, new)).is_err(),
            "{new}"
        );
    }
}

#[test]
fn past_settlements_cannot_hide_a_small_opening_obligation() {
    let mut doc = example();
    let mut settled = doc["payroll"][0].clone();
    settled["amount"] = json!(1e20);
    settled["cash_date"] = json!("2026-06-30");
    doc["payroll"].as_array_mut().unwrap().push(settled);
    let result = three_way_from_config(&doc.to_string()).unwrap();
    assert_eq!(
        amount(&result.balance_sheet, "2026-06", "paygw_payable"),
        30.0
    );
    assert_eq!(
        amount(&result.balance_sheet, "2026-07", "paygw_payable"),
        0.0
    );
}

#[test]
fn refuse_to_lose_a_small_payroll_movement_or_obligation() {
    let mut doc = example();
    doc["payroll"][0]["cash_date"] = json!("2026-09-01");
    let mut large = doc["payroll"][2].clone();
    large["component"] = json!("payg_withholding");
    large["amount"] = json!(1e16);
    doc["payroll"][0]["amount"] = json!(1);
    doc["payroll"].as_array_mut().unwrap().push(large);
    reject(&doc, "closing payroll liability");
    doc["payroll"][0]["obligation_date"] = json!("2026-07-01");
    reject(&doc, "payroll obligations");
}

fn july(revenue: f64) -> Value {
    json!({"entity":{
        "name":"Books","start_month":"2026-07","horizon_months":1,"tax_rate":0,
        "working_capital":{"dso_days":0,"dpo_days":0,"dio_days":0},
        "channels":[{"name":"Shop","annual_revenue":revenue,
            "seasonality":[0,0,0,0,0,0,1,0,0,0,0,0],"cogs_pct":0}]
    }})
}

#[test]
fn correct_net_income_cannot_excuse_a_lost_dollar_in_a_subtotal() {
    let mut gross = july(1e16);
    gross["entity"]["channels"][0]["cogs_pct"] = json!(1e-16);
    gross["entity"]["opex"] = json!([{"name":"Rent","kind":"fixed","monthly_amount":3}]);
    reject(&gross, "gross profit");
    let mut pretax = july(1e16);
    pretax["entity"]["tax_rate"] = json!(3e-16);
    pretax["entity"]["debt"] =
        json!([{"name":"Loan","kind":"loc","opening_balance":100,"annual_rate":0.12}]);
    reject(&pretax, "pretax income");
}

#[test]
fn sales_gst_cannot_erase_a_dollar_of_input_credit() {
    let mut doc = july(1e17);
    doc["entity"]["opex"] = json!([{"name":"Rent","kind":"fixed","monthly_amount":160}]);
    doc["gst"] = json!({"gst_rate":0.1,"creditable_purchases_pct":0.0625});
    reject(&doc, "GST cash");
}

#[test]
fn small_opening_liabilities_survive_payment_of_large_wages() {
    let mut doc = july(0.);
    doc["entity"]["opening_balances"] = json!({"cash":1e16+2.});
    let mut wages = example()["payroll"][0].clone();
    wages["component"] = json!("net_wages");
    wages["amount"] = json!(1e16);
    let mut tax = wages.clone();
    tax["component"] = json!("payroll_tax");
    tax["amount"] = json!(1);
    tax["cash_date"] = json!("2026-08-01");
    let mut comp = tax.clone();
    comp["component"] = json!("workers_comp");
    doc["payroll"] = json!([wages, tax, comp]);
    let sheet = three_way_from_config(&doc.to_string())
        .unwrap()
        .balance_sheet;
    assert_eq!(amount(&sheet, "2026-06", "total_liabilities"), 1e16 + 2.);
    assert_eq!(amount(&sheet, "2026-07", "total_liabilities"), 2.);
    assert_eq!(amount(&sheet, "2026-07", "cash"), 2.);
}

#[test]
fn small_payroll_residuals_accumulate_across_months() {
    let events: Vec<_> = [("06", 1e16), ("07", 7.5e-7), ("08", 7.5e-7)]
        .into_iter()
        .map(|(month, amount)| {
            json!({
                "component":"payg_withholding","source_period":format!("2026-{month}"),
                "obligation_date":format!("2026-{month}-01"),"amount":amount,
                "due_date":"2026-09-01","cash_date":"2026-09-01"
            })
        })
        .collect();
    let mut doc = json!({"start_month":"2026-07","horizon_months":1,"payroll":events});
    let first = monthly_settlement(&doc.to_string()).unwrap();
    assert_eq!(amount(&first, "2026-07", "payg_withholding_closing"), 1e16);
    doc["horizon_months"] = json!(2);
    let error = monthly_settlement(&doc.to_string()).unwrap_err();
    assert!(
        error.contains("2026-08") && error.contains("closing payroll liability"),
        "{error}"
    );
}

#[test]
fn a_paid_wage_must_survive_even_if_the_balance_sheet_balances() {
    let mut doc = july(1e16);
    doc["payroll"] = json!([example()["payroll"][1]]);
    doc["payroll"][0]["amount"] = json!(1);
    reject(&doc, "EBITDA");
    doc["payroll"][0]["amount"] = json!(2);
    let result = three_way_from_config(&doc.to_string()).unwrap();
    assert_eq!(
        amount(&result.cash_flow, "2026-07", "closing_cash"),
        1e16 - 2.0
    );
}

#[test]
fn the_first_open_quarter_can_have_no_prior_gst_or_payroll() {
    let mut doc = example();
    doc["entity"]["opening_balances"]["gst_payable"] = json!(0);
    for field in ["cash_date", "due_date", "obligation_date"] {
        doc["payroll"][0][field] = json!("2027-01-10");
    }
    let result = three_way_from_config(&doc.to_string()).unwrap();
    assert_eq!(
        amount(&result.balance_sheet, "2026-06", "paygw_payable"),
        0.0
    );
    assert_eq!(amount(&result.cash_flow, "2026-07", "gst"), 34.0);
}

#[test]
fn include_every_loan_in_opening_debt() {
    let mut doc = example();
    doc["entity"]["debt"] = json!([
        {"name":"A","kind":"loc","opening_balance":1e16,"annual_rate":0},
        {"name":"B","kind":"loc","opening_balance":1,"annual_rate":0}
    ]);
    reject(&doc, "opening debt");
}

#[test]
fn an_opening_payroll_group_must_reach_total_liabilities() {
    let mut doc = example();
    doc["gst"] = Value::Null;
    doc["entity"]["opening_balances"] = json!({});
    let mut item = doc["payroll"][0].clone();
    item["amount"] = json!(1e16);
    item["cash_date"] = json!("2027-01-01");
    doc["payroll"] = json!([item, item]);
    doc["payroll"][1]["component"] = json!("super_guarantee");
    doc["payroll"][1]["amount"] = json!(1.0);
    reject(&doc, "total liabilities");
}

#[test]
fn reject_a_small_new_liability_lost_in_other_payroll() {
    let mut doc = example();
    doc["gst"] = Value::Null;
    doc["entity"]["opening_balances"] = json!({"cash":1e16});
    doc["entity"]["capex_monthly"] = json!(0);
    doc["entity"]["da_monthly"] = json!(0);
    doc["entity"]["channels"][0]["annual_revenue"] = json!(0);
    doc["payroll"][0]["component"] = json!("workers_comp");
    doc["payroll"][0]["cash_date"] = json!("2027-02-01");
    doc["payroll"][0]["amount"] = json!(1e16);
    doc["payroll"][1]["component"] = json!("payroll_tax");
    doc["payroll"][1]["cash_date"] = json!("2027-02-01");
    doc["payroll"][1]["amount"] = json!(1);
    doc["payroll"].as_array_mut().unwrap().pop();
    reject(&doc, "other payroll liability");
}

#[test]
fn a_refund_rolls_past_sunday_and_a_holiday_and_an_unfinished_quarter_waits() {
    let payments = bas_schedule(BAS).unwrap();
    assert_eq!(payments.len(), 1);
    let p = &payments[0];
    assert_eq!(p.period_label, "2027Q2");
    assert_eq!(p.nominal_due_date.to_string(), "2027-02-28");
    assert_eq!(p.due_date.to_string(), "2027-03-02");
    assert_eq!(p.amount, -10.0);
}

#[test]
fn channel_dates_and_two_returns_in_one_month() {
    let due = |gst: Value, month: &str| {
        let doc = json!({"gst":gst,"net_gst":{(month):1}});
        bas_schedule(&doc.to_string()).unwrap()[0]
            .due_date
            .to_string()
    };
    assert_eq!(
        due(json!({"lodgment_channel":"online"}), "2026-09"),
        "2026-11-11"
    );
    assert_eq!(
        due(json!({"lodgment_channel":"agent"}), "2026-09"),
        "2026-11-25"
    );
    let agent =
        json!({"bas_cycle":"monthly","lodgment_channel":"agent","december_agent_date":true});
    assert_eq!(due(agent.clone(), "2026-12"), "2027-02-22");
    let mut doc = example();
    doc["gst"] = agent;
    doc["entity"]["horizon_months"] = json!(8);
    let result = three_way_from_config(&doc.to_string()).unwrap();
    assert_eq!(amount(&result.cash_flow, "2027-02", "gst"), -70.0);
}

#[test]
fn refuse_missing_dates_and_invalid_assumptions() {
    for (gst, net, reason) in [
        (json!({}), json!({"2027-09":1}), "reviewed dates"),
        (json!({}), json!({"2025-09":1}), "reviewed holidays"),
        (
            json!({"lodgment_channel":"agent"}),
            json!({"2027-06":1}),
            "no recorded agent",
        ),
        (
            json!({}),
            json!({"2026-07":1,"2026-09":1}),
            "missing GST month",
        ),
        (
            json!({"bas_cycle":"monthly","lodgment_channel":"online"}),
            json!({}),
            "monthly",
        ),
        (json!({"december_agent_date":true}), json!({}), "monthly"),
        (
            json!({"taxable_sales_pct":1.1}),
            json!({}),
            "taxable_sales_pct",
        ),
        (json!({"gst_rate":-1}), json!({}), "gst_rate"),
    ] {
        let doc = json!({"gst":gst,"net_gst":net});
        let error = bas_schedule(&doc.to_string()).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
}

#[test]
fn commands_emit_complete_json_or_nothing() {
    for (command, path) in [
        ("three-way", "rust/statements.yaml"),
        ("bas-schedule", "rust/bas.yaml"),
        ("monthly-settlement", "rust/settlement.yaml"),
        ("monthly-gst", "rust/monthly-gst.yaml"),
        ("gst-weekly-flows", "rust/gst-weekly.yaml"),
        ("weekly-settlement", "rust/weekly-settlement.yaml"),
    ] {
        let output = super::run(&[command, path]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap();
        let bad = super::run(&[command, "rust/example.yaml"]);
        assert_eq!(bad.status.code(), Some(2));
        assert!(bad.stdout.is_empty());
    }
}
