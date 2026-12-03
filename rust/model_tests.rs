use au_fpa_pack::{
    apply_receipt_delay, cashflow_from_config, holdout_backtest, schedules_from_config,
};
use serde_json::{Value, json};

const EXAMPLE: &str = include_str!("model.yaml");

fn sample() -> Value {
    yaml_serde::from_str(EXAMPLE).unwrap()
}

fn run(input: &Value) -> au_fpa_pack::MonthlyTable {
    cashflow_from_config(&input.to_string()).unwrap()
}

fn reject(input: &Value, reason: &str) {
    let result = cashflow_from_config(&input.to_string()).unwrap_err();
    assert!(result.contains(reason), "{result} (wanted {reason})");
}

#[test]
fn charge_interest_before_capping_principal_and_reconcile_cash() {
    let rows = cashflow_from_config(EXAMPLE).unwrap();
    let first = &rows["2026-07"];
    for (line, amount) in [
        ("revenue", 1200.0),
        ("cogs", 480.0),
        ("gross_profit", 720.0),
        ("opex", 420.0),
        ("ebitda", 300.0),
        ("interest", 2.5),
        ("tax", 71.875),
        ("wc_cash_impact", -360.0),
        ("operating_cash_flow", -134.375),
        ("change_in_cash", -254.375),
        ("ending_cash", 745.625),
    ] {
        assert_eq!(first[line].as_f64(), Some(amount), "{line}");
    }
    assert_eq!(first.len(), 17);
    assert_eq!(rows["2026-08"]["principal"].as_f64(), Some(50.0));
    assert_eq!(rows["2026-09"]["interest"].as_f64(), Some(1.0));
    assert_eq!(rows["2026-09"]["ending_cash"].as_f64(), Some(1108.75));
}

#[test]
fn fit_a_monthly_entity_using_only_the_training_value() {
    let actual = "score_lines: [revenue]
actuals_by_month:
  2026-06: {revenue: 900}
  2026-07: {revenue: 1200}";
    let result = holdout_backtest(actual, 1, |fit| {
        let mut cfg = sample();
        cfg["horizon_months"] = json!(1);
        cfg["channels"][0]["annual_revenue"] =
            json!(fit["2026-06"]["revenue"].as_f64().unwrap() * 12.0);
        cashflow_from_config(&cfg.to_string())
    })
    .unwrap();
    assert_eq!(result.per_line["revenue"], -0.25);
}

#[test]
fn schedules_preserve_trimmed_names_and_tie_to_cash_flow() {
    let tables = schedules_from_config(
        &EXAMPLE
            .replace("Sales", " ' Sales '")
            .replace("Rent", "' Rent '"),
    )
    .unwrap();
    let july = "2026-07";
    let value = |x: &yaml_serde::Value| x.as_f64().unwrap();
    assert_eq!(value(&tables.revenue[july]["Sales"]), 1200.0);
    assert_eq!(value(&tables.cogs[july]["Sales"]), 480.0);
    assert_eq!(value(&tables.opex[july]["Rent"]), 300.0);
    assert_eq!(value(&tables.opex[july]["Fees"]), 120.0);
    assert_eq!(value(&tables.debt[july]["ending_debt"]), 250.0);
    assert_eq!(value(&tables.debt["2026-09"]["ending_debt"]), 200.0);
    assert_eq!(tables.working_capital[july].len(), 7);
    for (month, row) in cashflow_from_config(EXAMPLE).unwrap() {
        assert_eq!(tables.revenue[&month]["total"], row["revenue"]);
        assert_eq!(tables.cogs[&month]["total"], row["cogs"]);
        assert_eq!(tables.opex[&month]["total"], row["opex"]);
        assert_eq!(tables.debt[&month]["principal"], row["principal"]);
        assert_eq!(
            tables.working_capital[&month]["wc_cash_impact"],
            row["wc_cash_impact"]
        );
    }
    let output = super::run(&["schedules", "rust/model.yaml"]);
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        serde_json::to_value(tables).unwrap()
    );
}

#[test]
fn reported_totals_must_include_small_lines_and_repayments() {
    let mut cfg = sample();
    cfg["opex"] = json!([
        {"name":"Fees","kind":"fixed","monthly_amount":1e16},
        {"name":"Rent","kind":"fixed","monthly_amount":1}
    ]);
    assert!(
        schedules_from_config(&cfg.to_string())
            .unwrap_err()
            .contains("opex")
    );
    cfg["opex"] = json!([]);
    cfg["debt"][0]["opening_balance"] = json!(1e16);
    cfg["debt"][0]["monthly_principal"] = json!(1);
    assert!(
        schedules_from_config(&cfg.to_string())
            .unwrap_err()
            .contains("loan balance")
    );
}

#[test]
fn refuse_a_nonfinite_closing_debt_even_when_no_interest_is_charged() {
    let mut cfg = sample();
    let loan = json!({"name":"A","kind":"loc","annual_rate":0,"opening_balance":1e308});
    cfg["debt"] = json!([loan, loan]);
    cfg["debt"][1]["name"] = json!("B");
    assert!(
        schedules_from_config(&cfg.to_string())
            .unwrap_err()
            .contains("ending_debt")
    );
}

#[test]
fn carry_uncollected_sales_write_offs_and_surplus_stock() {
    let mut cfg = sample();
    cfg["working_capital"] = json!({
        "collection_profile":[0.25,0.625], "opening_ar_collection_profile":[0.5,0.5],
        "bad_debt_share":0.125,"write_off_after_months":1,"dpo_days":0,"dio_days":0,
        "inventory_basis":"replenishment"
    });
    cfg["opening_balances"] = json!({"ar":100,"inventory":600});
    let tables = schedules_from_config(&cfg.to_string()).unwrap();
    let august = &tables.working_capital["2026-08"];
    assert_eq!(august["write_offs"].as_f64(), Some(150.0));
    assert_eq!(august["allowance"].as_f64(), Some(150.0));
    assert_eq!(august["gross_ar"].as_f64(), Some(900.0));
    assert_eq!(august["receipts"].as_f64(), Some(1100.0));
    assert_eq!(august["purchases"].as_f64(), Some(360.0));
    let rows = run(&cfg);
    assert_eq!(rows["2026-07"]["bad_debts"].as_f64(), Some(150.0));
    assert_eq!(rows["2026-07"]["ebitda"].as_f64(), Some(150.0));
    // Collect 300 of this month's sales and 50 from opening debtors.
    // Net debtors grow by 700 and consuming stock releases 480.
    assert_eq!(rows["2026-07"]["wc_cash_impact"].as_f64(), Some(-220.0));
    assert_eq!(rows["2026-08"]["wc_cash_impact"].as_f64(), Some(170.0));
    assert_eq!(rows["2026-09"]["wc_cash_impact"].as_f64(), Some(0.0));

    // Cash follows the refund even though July still accrues tax.
    cfg["income_tax"] = json!({"payments":{"2026-07":-15}});
    let paid = run(&cfg);
    assert_eq!(paid["2026-07"]["tax"].as_f64(), Some(34.375));
    assert_eq!(paid["2026-07"]["operating_cash_flow"].as_f64(), Some(-57.5));
}

fn loss_year() -> Value {
    let mut cfg = sample();
    cfg["horizon_months"] = json!(13);
    cfg["channels"][0]["growth_rate"] = json!(2.0);
    cfg["opex"] = json!([{"name":"Shop","kind":"fixed","monthly_amount":800}]);
    cfg["da_monthly"] = json!(0);
    cfg["debt"] = json!([]);
    cfg["income_tax"] = json!({"payments":{"2026-07":-15}});
    cfg
}

#[test]
fn allowance_cannot_hide_a_negative_collection() {
    let mut cfg = sample();
    cfg["working_capital"] = json!({
        "dpo_days":0,"dio_days":0,"collection_profile":[0.25,0.625],
        "opening_ar_collection_profile":[1],"bad_debt_share":0.125,"write_off_after_months":1
    });
    cfg["opening_balances"]["ar"] = json!(-350);
    reject(&cfg, "negative customer receipts of -50");
    cfg["opening_balances"]["ar"] = json!(-300);
    assert_eq!(run(&cfg).len(), 3);
}

fn deferred_sales() -> Value {
    json!({
        "name":"Books", "start_month":"2026-07", "horizon_months":2, "tax_rate":0,
        "channels":[{"name":"Sales","annual_revenue":12,"cogs_pct":0,"seasonality":vec![1; 12]}],
        "working_capital":{"dpo_days":0,"dio_days":0,
            "collection_profile":[0,0,1],"opening_ar_collection_profile":[0,0,1]},
        "opening_balances":{"cash":-0.5,"ar":100}
    })
}

#[test]
fn rounded_debtors_cannot_create_cash_before_collection() {
    let mut cfg = deferred_sales();
    for row in run(&cfg).values() {
        assert_eq!(row["ending_cash"].as_f64(), Some(-0.5));
    }
    cfg["opening_balances"]["ar"] = json!(1_u64 << 53);
    reject(&cfg, "2026-07: customer receipts");
    cfg["horizon_months"] = json!(1);
    reject(&cfg, "2026-07: customer receipts");

    // Even within reconciliation tolerance, either the schedule or the
    // rounded balance movement alone can imply a negative receipt.
    cfg["working_capital"]["opening_ar_collection_profile"] = json!([1]);
    for (sales, opening) in [(1_u64 << 32, -1.1e-6), (1_u64 << 33, -0.98e-6)] {
        cfg["channels"][0]["annual_revenue"] = json!(12 * sales);
        cfg["opening_balances"]["ar"] = json!(opening);
        reject(&cfg, "negative customer receipts");
    }
}

#[test]
fn reconcile_profile_cash_even_when_large_accruals_cancel() {
    let mut cfg = deferred_sales();
    cfg["horizon_months"] = json!(1);
    cfg["channels"][0]["annual_revenue"] = json!(12 * (1_u64 << 53));
    cfg["opening_balances"] = json!({"cash":-0.125,"ar":100});
    cfg["working_capital"] = json!({
        "dpo_days":0,"dio_days":0,"collection_profile":[0,0.25],
        "opening_ar_collection_profile":[0,1],"bad_debt_share":0.75,"write_off_after_months":1
    });
    assert_eq!(run(&cfg)["2026-07"]["ending_cash"].as_f64(), Some(-0.125));
    cfg["opening_balances"]["ar"] = json!(100.25);
    reject(&cfg, "2026-07: customer receipts");

    // The debtor movement can reconcile exactly whilst a small fee rounds away.
    cfg["working_capital"] = json!({"dpo_days":0,"dio_days":0,"collection_profile":[0,1]});
    cfg["opening_balances"] = json!({"cash":0.125});
    cfg["opex"] = json!([{"name":"Fee","kind":"fixed","monthly_amount":0.25}]);
    reject(&cfg, "2026-07: operating cash");
}

#[test]
fn small_closing_differences_accumulate_across_months() {
    let mut cfg = deferred_sales();
    cfg["channels"][0]["annual_revenue"] = json!(12.0 * 0.0000006);
    cfg["working_capital"] = json!({"dpo_days":0,"dio_days":0,"collection_profile":[1]});
    cfg["opening_balances"] = json!({"cash":1_u64 << 40});
    reject(&cfg, "2026-08: closing cash");
}

#[test]
fn a_replenishment_cannot_disappear_into_opening_stock() {
    let mut cfg = deferred_sales();
    cfg["horizon_months"] = json!(1);
    cfg["channels"][0]["cogs_pct"] = json!(1);
    cfg["working_capital"] = json!({
        "dpo_days":0,"dio_days":15,"collection_profile":[0,1],"inventory_basis":"replenishment"
    });
    cfg["opening_balances"] = json!({"cash":0.5,"inventory":14});
    cfg["channels"][0]["annual_revenue"] = json!(120);
    assert_eq!(run(&cfg)["2026-07"]["ending_cash"].as_f64(), Some(-0.5));
    // Both cases buy one dollar of stock. Only the large opening loses it.
    cfg["opening_balances"]["inventory"] = json!(1_u64 << 53);
    cfg["channels"][0]["annual_revenue"] = json!((1_u64 << 56) + 16);
    reject(&cfg, "2026-07: purchases");

    // Rounding the order down to zero must not leave stock below target.
    cfg["working_capital"]["dio_days"] = json!(7.5);
    cfg["channels"][0]["annual_revenue"] = json!(12.0 * (2.0_f64.powi(53) + 2.0));
    cfg["opening_balances"]["inventory"] = json!(5 * (1_u64 << 51) + 2);
    reject(&cfg, "purchases miss the inventory target");

    // A smaller lost purchase is within tolerance on its own. Together
    // with a fee lost in closing cash it must still fail the direct check.
    let unit = 2.0_f64.powi(-20);
    cfg["working_capital"]["dio_days"] = json!(15);
    cfg["channels"][0]["annual_revenue"] = json!((2.0_f64.powi(56) + 16.0) * unit);
    cfg["opening_balances"] = json!({"cash":1_u64 << 34,"inventory":1_u64 << 33});
    cfg["opex"] = json!([{"name":"Fee","kind":"fixed","monthly_amount":unit}]);
    reject(&cfg, "2026-07: closing cash");
}

#[test]
fn offset_large_receipts_against_capex_without_overflowing_the_check() {
    let mut cfg = deferred_sales();
    let big = 2.0_f64.powi(1023);
    cfg["horizon_months"] = json!(1);
    cfg["channels"][0]["annual_revenue"] = json!(0);
    cfg["working_capital"]["opening_ar_collection_profile"] = json!([1]);
    cfg["opening_balances"] = json!({"cash":big,"ar":big});
    cfg["capex_monthly"] = json!(big);
    assert_eq!(run(&cfg)["2026-07"]["ending_cash"].as_f64(), Some(big));
}

#[test]
fn stop_before_a_carried_loss_or_income_overflows() {
    let mut cfg = loss_year();
    cfg["opening_balances"]["nol"] = json!(1.65e308);
    cfg["income_tax"]["forecast_losses_deductible"] = json!(true);
    cfg["opex"][0]["monthly_amount"] = json!(2.5e306);
    reject(&cfg, "loss balance");
    cfg["opex"][0]["monthly_amount"] = json!(1e308);
    reject(&cfg, "income to date");
}

#[test]
fn stop_when_losses_of_unknown_deductibility_overflow() {
    let mut cfg = loss_year();
    cfg["horizon_months"] = json!(25);
    cfg["opex"][0]["monthly_amount"] = json!(8e306);
    // Refunds keep cash finite whilst each completed year adds a loss.
    for i in 6..31 {
        let month = format!("{}-{:02}", 2026 + i / 12, i % 12 + 1);
        cfg["income_tax"]["payments"][month] = json!(-8e306);
    }
    reject(&cfg, "2028-07: uncertain loss balance");
}

#[test]
fn one_month_without_expenses_has_positive_zero_opex() {
    let mut cfg = sample();
    cfg["horizon_months"] = json!(1);
    cfg["opex"] = json!([]);
    let opex = run(&cfg)["2026-07"]["opex"].as_f64().unwrap();
    assert_eq!(opex.to_bits(), 0);
}

#[test]
fn close_the_june_year_before_using_a_forecast_loss() {
    let mut cfg = loss_year();
    reject(&cfg, "forecast_losses_deductible");
    cfg["income_tax"]["forecast_losses_deductible"] = json!(true);
    let rows = run(&cfg);
    assert_eq!(rows["2026-07"]["tax_paid"].as_f64(), Some(-15.0));
    assert_eq!(
        rows["2026-07"]["operating_cash_flow"].as_f64(),
        Some(-425.0)
    );
    assert_eq!(rows["2027-07"]["tax"].as_f64(), Some(100.0));
    cfg["income_tax"]["forecast_losses_deductible"] = json!(false);
    assert_eq!(run(&cfg)["2027-07"]["tax"].as_f64(), Some(340.0));
    cfg["income_tax"] = json!({});
    cfg["tax_rate"] = json!(0.0);
    assert_eq!(run(&cfg)["2027-07"]["tax"].as_f64(), Some(0.0));
}

#[test]
fn reverse_a_provision_without_reversing_a_payment() {
    let mut cfg = loss_year();
    cfg["channels"][0]["seasonality"] = json!([0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0]);
    cfg["income_tax"] = json!({"payments":{"2026-07":20},"forecast_losses_deductible":false});
    let rows = run(&cfg);
    assert_eq!(rows["2026-08"]["tax"].as_f64(), Some(-200.0));
    assert_eq!(rows["2026-08"]["tax_paid"].as_f64(), Some(0.0));
    assert_eq!(
        rows["2026-08"]["operating_cash_flow"].as_f64(),
        Some(3520.0)
    );
}

#[test]
fn refuse_bad_entity_inputs() {
    for (key, value, reason) in [
        ("unknown", json!(0), "unknown field"),
        ("horizon_months", json!(121), "1 to 120"),
        ("start_month", json!("9999-12"), "past 9999"),
        ("tax_rate", json!(-0.1), "tax_rate"),
        ("channels", json!([]), "at least one channel"),
        ("opex", json!(null), "null"),
        (
            "opening_balances",
            json!({"income_tax_payable":3}),
            "needs income_tax",
        ),
        (
            "income_tax",
            json!({"payments":{"2026-10":1}}),
            "outside forecast",
        ),
        (
            "debt",
            json!([{"name":" ","kind":"loc","annual_rate":0,"opening_balance":0}]),
            "blank",
        ),
        (
            "opex",
            json!([{"name":"Straße","kind":"fixed"},{"name":" STRASSE ","kind":"fixed"}]),
            "duplicate",
        ),
    ] {
        let mut cfg = sample();
        cfg[key] = value;
        reject(&cfg, reason);
    }
    let mut cfg = loss_year();
    cfg["start_month"] = json!("2026-06");
    reject(&cfg, "July start");
}

#[test]
fn names_are_unique_within_each_table_and_total_is_available_for_loans() {
    let mut cfg = sample();
    cfg["opex"][0]["name"] = json!("Sales");
    cfg["debt"][0]["name"] = json!("Total");
    assert_eq!(run(&cfg).len(), 3);
    cfg["debt"][1]["name"] = json!(" total ");
    reject(&cfg, "duplicate debt");
    cfg["opex"][0]["name"] = json!("TOTAL");
    reject(&cfg, "reserved");
    let mut cfg = sample();
    let extra = cfg["channels"][0].clone();
    cfg["channels"].as_array_mut().unwrap().push(extra);
    reject(&cfg, "duplicate channel");
}

#[test]
fn reject_invalid_channels_and_nonfinite_cash() {
    for (key, value, reason) in [
        ("name", json!(" Total "), "reserved"),
        ("growth_rate", json!(-1), "growth_rate"),
        ("cogs_pct", json!(2), "cogs_pct"),
        ("seasonality", json!(vec![0; 12]), "finite positive"),
        (
            "seasonality",
            json!([1, 1, 1, 1, 1, -1, 1, 1, 1, 1, 1, 1]),
            "non-negative",
        ),
    ] {
        let mut cfg = sample();
        cfg["channels"][0][key] = value;
        reject(&cfg, reason);
    }
    assert!(
        cashflow_from_config(&EXAMPLE.replace("cash: 1000", "cash: .inf"))
            .unwrap_err()
            .contains("finite")
    );
}

#[test]
fn refuse_inconsistent_profiles_and_impossible_working_capital() {
    for (change, reason) in [
        (json!({"dso_days":null}), "exactly one"),
        (json!({"collection_profile":[1]}), "exactly one"),
        (
            json!({"opening_ar_collection_profile":[1]}),
            "need collection_profile",
        ),
        (json!({"bad_debt_share":0.1}), "write-off lag"),
        (json!({"write_off_after_months":1}), "write-off lag"),
        (json!({"dso_days":null,"collection_profile":[]}), "empty"),
        (
            json!({"dso_days":null,"collection_profile":[0.99]}),
            "sum to",
        ),
        (
            json!({"dso_days":null,"collection_profile":[0.1,0.2,0.7]}),
            "opening receivables",
        ),
        (json!({"dso_days":60}), "negative customer receipts"),
        (json!({"dpo_days":60}), "negative supplier payments"),
    ] {
        let mut cfg = sample();
        cfg["opening_balances"]["ar"] = json!(20);
        cfg["working_capital"]
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        reject(&cfg, reason);
    }
    let mut cfg = sample();
    cfg["opening_balances"]["inventory"] = json!(1000);
    reject(&cfg, "negative purchases");
}

#[test]
fn default_year_and_income_year_carry_the_unused_opening_loss() {
    let mut cfg = sample();
    cfg.as_object_mut().unwrap().remove("opening_balances");
    cfg.as_object_mut().unwrap().remove("opex");
    cfg.as_object_mut().unwrap().remove("debt");
    assert_eq!(run(&cfg)["2026-07"]["ending_cash"].as_f64(), Some(162.5));
    let mut cfg = sample();
    cfg.as_object_mut().unwrap().remove("horizon_months");
    assert_eq!(run(&cfg).len(), 12);
    cfg["horizon_months"] = json!(13);
    cfg["income_tax"] = json!({});
    cfg["opening_balances"]["nol"] = json!(3500);
    let rows = run(&cfg);
    assert_eq!(rows["2027-06"]["tax"].as_f64(), Some(0.0));
    assert_eq!(rows["2027-07"]["tax"].as_f64(), Some(63.75));
}

#[test]
fn a_final_residual_can_break_a_tie_at_the_collection_tolerance() {
    // The target is 2^-52 with one unit of slack at the loss share.
    // The first two terms sum to the midpoint just above the upper limit.
    let mut cfg = sample();
    cfg["working_capital"] = json!({
        "dpo_days":0, "dio_days":0, "write_off_after_months":0,
        "bad_debt_share":1.0 - 2.0_f64.powi(-52),
        "collection_profile":[3.0 * 2.0_f64.powi(-53),2.0_f64.powi(-105),0.0]
    });
    assert_eq!(run(&cfg).len(), 3);
    cfg["working_capital"]["collection_profile"][2] = json!(2.0_f64.powi(-162));
    reject(&cfg, "sum to");
}

#[test]
fn move_one_receipt_without_changing_profit_or_the_original() {
    let rows = run(&sample());
    let moved = apply_receipt_delay(&rows, "2026-07", "2026-09", 120.0).unwrap();
    for (month, original) in &rows {
        assert_eq!(moved[month]["net_income"], original["net_income"]);
    }
    assert_eq!(rows["2026-07"]["ending_cash"].as_f64(), Some(745.625));
    assert_eq!(moved["2026-07"]["ending_cash"].as_f64(), Some(625.625));
    assert_eq!(moved["2026-08"]["ending_cash"].as_f64(), Some(782.0));
    assert_eq!(
        moved["2026-09"]["ending_cash"],
        rows["2026-09"]["ending_cash"]
    );
    assert_eq!(
        apply_receipt_delay(&rows, "2026-07", "2026-07", 12.0).unwrap(),
        rows
    );
    let out = super::run(&[
        "cashflow",
        "rust/model.yaml",
        "--delay",
        "2026-07",
        "2026-09",
        "120",
    ]);
    assert!(out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        serde_json::to_value(moved).unwrap()
    );
}

#[test]
fn refuse_invalid_shifts_and_mixed_tax_bases() {
    let mut rows = run(&sample());
    let mut incomplete = rows.clone();
    incomplete.get_mut("2026-08").unwrap().remove("capex");
    assert!(
        apply_receipt_delay(&incomplete, "2026-07", "2026-09", 10.0)
            .unwrap_err()
            .contains("2026-08: need a finite capex")
    );
    assert!(apply_receipt_delay(&rows, "2026-06", "2026-09", 10.0).is_err());
    assert!(apply_receipt_delay(&rows, "2026-07", "2026-09", f64::NAN).is_err());
    rows.get_mut("2026-08")
        .unwrap()
        .insert("tax_paid".into(), 0.into());
    assert!(apply_receipt_delay(&rows, "2026-07", "2026-09", 10.0).is_err());
    let bad = super::run(&[
        "cashflow",
        "rust/model.yaml",
        "--delay",
        "2026-07",
        "2026-08",
        "NaN",
    ]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
}

#[test]
fn command_runs_without_python_and_rejects_an_unrelated_input() {
    let output = super::run(&["cashflow", "rust/model.yaml"]);
    assert!(output.status.success());
    let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        actual,
        serde_json::to_value(cashflow_from_config(EXAMPLE).unwrap()).unwrap()
    );
    let bad = super::run(&["cashflow", "rust/monthly.yaml"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
}
