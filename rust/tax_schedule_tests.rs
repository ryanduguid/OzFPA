use au_fpa_pack::{
    cash13, cashflow_from_config, company_tax_schedule, fbt_schedule, fbt_weekly_flows,
    income_tax_payment, individual_trust_tax_schedule, payg_instalment_schedule, payments_by_month,
    tax_report,
};
use serde_json::{Value, json, to_value};

const PAYG: &str = include_str!("payg-instalments.yaml");
const FBT: &str = include_str!("fbt.yaml");
const FBT_WEEKLY: &str = include_str!("fbt-weekly.yaml");
const COMPANY: &str = include_str!("company-tax.yaml");
const INDIVIDUAL: &str = include_str!("individual-trust-tax.yaml");
const DATED: &str = include_str!("income-tax-payment.yaml");
const REPORT: &str = include_str!("tax-report.yaml");

fn yaml(source: &str) -> Value {
    to_value(yaml_serde::from_str::<yaml_serde::Value>(source).unwrap()).unwrap()
}

#[test]
fn instalments_use_only_completed_quarters_and_pay_on_the_applicable_statement() {
    let rows = payg_instalment_schedule(PAYG).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].quarter, "2027Q2");
    assert_eq!(rows[0].due_date.to_string(), "2027-03-02");
    assert_eq!(rows[0].amount, 150.0);
    let ordinary = PAYG.replace("payer: true", "payer: false");
    let rows = payg_instalment_schedule(&ordinary).unwrap();
    assert_eq!(rows[0].due_date.to_string(), "2027-01-21");
    let agent = format!("{ordinary}\nchannel: agent\ndecember_agent_date: true");
    let rows = payg_instalment_schedule(&agent).unwrap();
    assert_eq!(rows[0].due_date.to_string(), "2027-02-22");
    let income = "instalment_income: {2026-07: 1e16, 2026-08: 1, 2026-09: 1}\ndeferred_bas_payer: true\nrate: 0.5";
    assert_eq!(
        payg_instalment_schedule(income).unwrap()[0].amount,
        5000000000000001.0
    );
}

#[test]
fn the_notice_date_overrides_the_statement_only_if_it_follows_the_quarter() {
    let mut input = yaml(PAYG);
    input.as_object_mut().unwrap().remove("rate");
    input["deferred_bas_payer"] = json!(false);
    input["channel"] = json!("agent");
    input["december_agent_date"] = json!(true);
    for (notice, due) in [
        ("2026-12-31", "2027-02-22"),
        ("2027-01-30", "2027-02-22"),
        ("2027-02-02", "2027-02-23"),
    ] {
        input["notified_amounts"] = json!({"2026-12":{"amount": 321.0,"notified_on":notice}});
        let rows = payg_instalment_schedule(&input.to_string()).unwrap();
        assert_eq!(rows[0].amount, 321.0);
        assert_eq!(rows[0].due_date.to_string(), due);
    }
    input["notified_amounts"]["2027-03"] = json!({"amount":4,"notified_on":"2027-03-01"});
    assert!(
        payg_instalment_schedule(&input.to_string())
            .unwrap_err()
            .contains("does not finish")
    );
    input["notified_amounts"] = json!({});
    assert!(
        payg_instalment_schedule(&input.to_string())
            .unwrap_err()
            .contains("has no amount")
    );
}

#[test]
fn instalments_refuse_ambiguous_methods_and_invalid_income() {
    for source in [
        PAYG.replace("rate: 0.025", ""),
        PAYG.replace("rate: 0.025", "rate: 0.025\nnotified_amounts: {}"),
        PAYG.replace("rate: 0.025", "rate: 1.025"),
        PAYG.replace("  2026-11: 2000", ""),
        PAYG.replace("  2026-10: 1000", ""),
        PAYG.replace("2027-01: 10", "2027-01: -10"),
        format!("{PAYG}\nchannel: agent\ndecember_agent_date: true"),
        format!(
            "{}\nchannel: online",
            PAYG.replace("payer: true", "payer: false")
        ),
        format!(
            "{}\ndecember_agent_date: true",
            PAYG.replace("payer: true", "payer: false")
        ),
    ] {
        assert!(payg_instalment_schedule(&source).is_err(), "{source}");
    }
    assert!(payg_instalment_schedule(
        "instalment_income: {2027-07: 1, 2027-08: 1, 2027-09: 1}\ndeferred_bas_payer: true\nrate: 0.025"
    ).unwrap_err().contains("reviewed dates"));
    assert!(
        payg_instalment_schedule("instalment_income: {}\ndeferred_bas_payer: true\nrate: 0.025")
            .is_err()
    );
}

#[test]
fn fbt_refunds_need_an_expected_cash_date() {
    let payment = fbt_schedule(FBT).unwrap().remove(0);
    assert_eq!(payment.nominal_due_date.to_string(), "2027-05-21");
    let agent = fbt_schedule(&FBT.replace("original", "agent"))
        .unwrap()
        .remove(0);
    assert_eq!(agent.due_date.to_string(), "2027-06-25");
    for (old, replacement) in [("2027", "2028"), ("2027", "0"), ("500", ".nan")] {
        assert!(fbt_schedule(&FBT.replace(old, replacement)).is_err());
    }

    let flows = fbt_weekly_flows(FBT_WEEKLY).unwrap();
    assert_eq!(flows.disbursements[0].start_week, 1);
    assert_eq!(flows.receipts[0].start_week, 2);
    let cfg = json!({"opening_cash":600, "weeks":2, "receipts":flows.receipts,
                    "disbursements":flows.disbursements, "window_start":"2027-05-17"});
    let forecast = cash13(&cfg.to_string(), None).unwrap();
    assert_eq!(
        forecast
            .weekly
            .iter()
            .map(|w| w.ending_cash)
            .collect::<Vec<_>>(),
        [100.0, 185.0]
    );
    for expected in ["null", "2027-05-31"] {
        let flows = fbt_weekly_flows(&FBT_WEEKLY.replace("2027-05-25", expected)).unwrap();
        assert!(flows.receipts.is_empty());
        assert_eq!(flows.disbursements.len(), 1);
    }
    assert!(fbt_weekly_flows(&FBT_WEEKLY.replace("weeks: 2", "weeks: 0")).is_err());
    assert!(fbt_weekly_flows(&FBT_WEEKLY.replace("amount: -85", "amount: -.inf")).is_err());
}

#[test]
fn weekly_payment_and_refund_labels_trim_python_whitespace() {
    let padded = FBT_WEEKLY.replace("\"2027\"", "\"2027\\u001c\\u00a0\"");
    let flows = fbt_weekly_flows(&padded).unwrap();
    assert_eq!(flows.disbursements[0].name, "FBT 2027");
    assert_eq!(flows.receipts[0].name, "FBT 2027");
}

#[test]
fn income_tax_keeps_nominal_dates_and_refuses_unknown_categories() {
    let row = company_tax_schedule(COMPANY).unwrap().remove(0);
    assert_eq!(row.period_label, "2025-26");
    assert_eq!(row.nominal_due_date.to_string(), "2027-02-28");
    assert_eq!(row.due_date.to_string(), "2027-03-02");
    assert!(company_tax_schedule(&COMPANY.replace("self_preparing_other", "unknown")).is_err());
    assert!(company_tax_schedule(&COMPANY.replace("2026", "2027")).is_err());
    assert!(company_tax_schedule(&COMPANY.replace("1000", "-1")).is_err());
    assert!(income_tax_payment(&DATED.replace("2026", "0")).is_err());
    let row = income_tax_payment(DATED).unwrap().remove(0);
    assert_eq!(row.due_date.to_string(), "2027-03-22");
}

#[test]
fn individual_and_trust_payment_dates_use_the_notice_or_the_staggered_table() {
    for (lodged, nominal, effective) in [
        ("2027-02-12", "2027-03-21", "2027-03-22"),
        ("2027-02-13", "2027-04-21", "2027-04-21"),
        ("2027-03-12", "2027-04-21", "2027-04-21"),
        ("2027-03-13", "2027-06-05", "2027-06-08"),
        ("2027-06-05", "2027-06-05", "2027-06-08"),
    ] {
        let row = individual_trust_tax_schedule(&INDIVIDUAL.replace("2027-02-12", lodged))
            .unwrap()
            .remove(0);
        assert_eq!(row.nominal_due_date.to_string(), nominal);
        assert_eq!(row.due_date.to_string(), effective);
    }
    assert!(
        individual_trust_tax_schedule(&INDIVIDUAL.replace("2027-02-12", "2027-06-06")).is_err()
    );
    assert!(
        individual_trust_tax_schedule(&format!("{INDIVIDUAL}\nnotice_given_on: 2027-02-18"))
            .is_err()
    );
    for (lodged, notice, due) in [
        ("2026-11-02", "2026-11-09", "2026-11-30"),
        ("2026-11-03", "2026-11-09", "2026-11-23"),
        ("2026-08-02", "2026-08-20", "2026-11-23"),
        ("2026-11-02", "null", "2026-11-23"),
    ] {
        let config = format!(
            "income_year: 2026\namount: 900\ncategory: self_lodger\nlodged_on: {lodged}\nnotice_given_on: {notice}"
        );
        let row = individual_trust_tax_schedule(&config).unwrap().remove(0);
        assert_eq!(row.due_date.to_string(), due);
    }
}

#[test]
fn the_report_keeps_refunds_and_totals_payroll_by_obligation_and_due_date() {
    let mut input = yaml(REPORT);
    let events = input["payroll"].as_array_mut().unwrap();
    events[0]["amount"] = json!(1e16);
    events[1]["amount"] = json!(1.0);
    let mut other = events[1].clone();
    events.push(other.clone());
    other["component"] = json!("payroll_tax");
    events.push(other.clone());
    other["component"] = json!("super_guarantee");
    events.push(other.clone());
    other["component"] = json!("net_wages");
    events.push(other);
    let report = tax_report(&input.to_string()).unwrap();
    assert_eq!(
        report
            .iter()
            .map(|r| (r.obligation, r.period.as_str(), r.amount))
            .collect::<Vec<_>>(),
        [
            ("Company income tax", "2025-26", 1000.0),
            ("GST (BAS)", "2027Q2", -10.0),
            ("PAYG instalment", "2027Q2", 150.0),
            (
                "PAYG withholding",
                "2027-01 to 2027-02",
                10000000000000002.0
            ),
            ("Payroll tax", "2027-01", 1.0),
            ("Super guarantee", "2027-01", 1.0),
            ("FBT", "2027", 500.0),
        ]
    );
    assert!(report[0].nominal_due_date.is_some());
    assert!(report[3].nominal_due_date.is_none());
    assert!(tax_report("{}").unwrap().is_empty());
    assert!(tax_report(&REPORT.replace("-10}", ".nan}")).is_err());
}

#[test]
fn scheduled_tax_payments_feed_the_monthly_forecast() {
    let payg = payg_instalment_schedule(PAYG).unwrap();
    let company = company_tax_schedule(COMPANY).unwrap();
    let individual = individual_trust_tax_schedule(INDIVIDUAL).unwrap();
    let mut schedule = to_value(payg).unwrap().as_array().unwrap().clone();
    schedule.extend(
        to_value(company)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .cloned(),
    );
    schedule.extend(
        to_value(individual)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .cloned(),
    );
    let totals = payments_by_month(&json!({"schedule":schedule}).to_string()).unwrap();
    assert_eq!(totals["2027-03"], 1350.0);
    let mut entity = yaml(include_str!("model.yaml"));
    entity["start_month"] = json!("2026-07");
    entity["horizon_months"] = json!(12);
    entity["income_tax"] = json!({"payments":totals});
    let forecast = cashflow_from_config(&entity.to_string()).unwrap();
    assert_eq!(forecast["2027-03"]["tax_paid"].as_f64(), Some(1350.0));

    let date = "2027-03-02";
    for amounts in [[1e16, 9.99, -1e16], [-1e16, 9.99, 1e16]] {
        let rows = amounts.map(|amount| json!({"due_date":date, "amount":amount}));
        let totals = payments_by_month(&json!({"schedule":rows}).to_string()).unwrap();
        assert_eq!(totals["2027-03"], 9.99);
    }
    assert!(payments_by_month("schedule: [{due_date: 2027-03-02, amount: .inf}]").is_err());
}

#[test]
fn signed_payment_totals_rescale_only_when_no_input_precision_is_lost() {
    let part = 2.0_f64.powi(969);
    let schedule = |amounts: &[f64]| {
        let rows: Vec<_> = amounts
            .iter()
            .map(|amount| json!({"due_date":"2027-03-02","amount":amount}))
            .collect();
        json!({"schedule":rows}).to_string()
    };
    let config = schedule(&[f64::MAX, part, part, -f64::MAX]);
    assert_eq!(
        payments_by_month(&config).unwrap()["2027-03"],
        2.0_f64.powi(970)
    );
    assert!(payments_by_month(&schedule(&[f64::MAX, f64::MAX])).is_err());
    let loss = schedule(&[f64::MAX, part * 2.0, f64::from_bits(1), -f64::MAX]);
    assert!(
        payments_by_month(&loss)
            .unwrap_err()
            .contains("losing precision")
    );
}

#[test]
fn the_tax_commands_emit_complete_json_or_nothing() {
    for (command, path) in [
        ("payg-instalment-schedule", "rust/payg-instalments.yaml"),
        ("fbt-schedule", "rust/fbt.yaml"),
        ("fbt-weekly-flows", "rust/fbt-weekly.yaml"),
        ("company-tax-schedule", "rust/company-tax.yaml"),
        (
            "individual-trust-tax-schedule",
            "rust/individual-trust-tax.yaml",
        ),
        ("income-tax-payment", "rust/income-tax-payment.yaml"),
        ("payments-by-month", "rust/tax-payments.yaml"),
        ("tax-report", "rust/tax-report.yaml"),
    ] {
        let output = super::run(&[command, path]);
        assert!(
            output.status.success(),
            "{}: {}",
            command,
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap();
        let bad = super::run(&[command, "rust/example.yaml"]);
        assert_eq!(bad.status.code(), Some(2));
        assert!(bad.stdout.is_empty());
    }
}
