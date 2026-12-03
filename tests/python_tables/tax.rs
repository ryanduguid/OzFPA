use serde_json::{Value, json};

pub(super) fn schedules(rows: &mut Vec<Value>) {
    let start = rows.len();
    for (command, source) in [
        (
            "payg-instalment-schedule",
            include_str!("../../rust/payg-instalments.yaml"),
        ),
        ("fbt-schedule", include_str!("../../rust/fbt.yaml")),
        (
            "fbt-weekly-flows",
            include_str!("../../rust/fbt-weekly.yaml"),
        ),
        (
            "company-tax-schedule",
            include_str!("../../rust/company-tax.yaml"),
        ),
        (
            "individual-trust-tax-schedule",
            include_str!("../../rust/individual-trust-tax.yaml"),
        ),
        (
            "income-tax-payment",
            include_str!("../../rust/income-tax-payment.yaml"),
        ),
        (
            "payments-by-month",
            include_str!("../../rust/tax-payments.yaml"),
        ),
        ("tax-report", include_str!("../../rust/tax-report.yaml")),
    ] {
        rows.push(json!([command, source, null]));
    }
    let income = json!({
        "2026-07":4324.15,"2026-08":0.0,"2026-09":1311.98,
        "2026-10":3001.15,"2026-11":2123.25,"2026-12":6277.70,"2027-01":12.5
    });
    for (channel, deferred, december_agent_date) in [
        ("original", false, false),
        ("online", true, false),
        ("agent", true, false),
        ("agent", false, true),
    ] {
        rows.push(json!(["payg-instalment-schedule", {
            "instalment_income":income,"deferred_bas_payer":deferred,"channel":channel,
            "december_agent_date":december_agent_date,"rate":0.085
        }, null]));
    }
    for end in ["2026-12-31", "2027-02-05"] {
        rows.push(json!(["payg-instalment-schedule", {
            "instalment_income":income,"deferred_bas_payer":false,"channel":"agent",
            "december_agent_date":true,"notified_amounts":{
                "2026-09":{"amount":357.18,"notified_on":"2026-10-13"},
                "2026-12":{"amount":421.33,"notified_on":end}
            }
        }, null]));
    }
    for channel in ["agent", "online"] {
        rows.push(
            json!(["fbt-schedule", {"fbt_year":2027,"channel":channel,"amount":-49.15}, null]),
        );
    }
    rows.push(json!(["fbt-weekly-flows", {"window_start":"2027-05-10","schedule":[]}, null]));
    rows.push(json!(["fbt-weekly-flows", {"window_start":"2027-05-10","schedule":[
        {"period_label":"2027","nominal_due_date":"2027-05-21","due_date":"2027-05-21","amount":-23.1},
        {"period_label":"2027","nominal_due_date":"2027-06-25","due_date":"2027-06-25","amount":54.2}
    ]}, null]));
    for category in [
        "required_by_31_october",
        "large_medium_taxable_last_year",
        "large_medium_not_taxable_last_year",
        "exited_consolidated_group",
        "agent_total_income_over_2m",
        "agent_other",
    ] {
        rows.push(json!(["company-tax-schedule",
            {"income_year":2026,"amount":2345.67,"category":category},null]));
    }
    for category in [
        "self_lodger",
        "prior_return_outstanding",
        "large_medium_trust_taxable",
        "large_medium_trust_not_taxable",
        "new_registrant_large_medium_trust",
        "liability_20000_or_more",
    ] {
        for notice in [None, Some("2027-04-01")] {
            rows.push(json!(["individual-trust-tax-schedule",{
                "income_year":2026,"category":category,"lodged_on":"2026-09-01",
                "notice_given_on":notice,"amount":529.91},null]));
        }
    }
    for lodged in ["2027-02-13", "2027-03-12", "2027-03-13", "2027-06-05"] {
        rows.push(json!(["individual-trust-tax-schedule",{
            "income_year":2026,"category":"due_15_may","lodged_on":lodged,"amount":827.25},null]));
    }
    rows.push(json!(["tax-report", {}, null]));
    let payroll: Vec<_> = [("2026-12", 1e16), ("2026-11", 1.0), ("2026-10", 1.0)]
        .into_iter()
        .map(|(month, amount)| json!({
            "component":"payroll_tax","source_period":month,"obligation_date":format!("{month}-12"),
            "due_date":"2027-01-21","cash_date":"2027-01-19","amount":amount
        }))
        .collect();
    rows.push(json!(["tax-report", {"payroll":payroll}, null]));
    rows.push(json!(["payments-by-month", {"schedule":[]}, null]));
    let rows_in =
        [1e16, 9.99, -1e16].map(|amount| json!({"amount":amount,"due_date":"2027-03-02"}));
    rows.push(json!(["payments-by-month", {"schedule":rows_in}, null]));
    rows.push(json!(["payg-instalment-schedule", {
        "instalment_income":{"2026-07":1e16,"2026-08":1.0,"2026-09":1.0},
        "deferred_bas_payer":true,"rate":0.5
    }, null]));
    let part = 2.0_f64.powi(969);
    let extreme = [f64::MAX, part, part, -f64::MAX]
        .map(|amount| json!({"amount":amount,"due_date":"2027-03-02"}));
    rows.push(json!(["payments-by-month", {"schedule":extreme}, null]));
    assert_eq!(rows.len() - start, 46);
}
