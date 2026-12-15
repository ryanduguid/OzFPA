use serde_json::{Value, json};

pub(super) fn schedules(rows: &mut Vec<Value>) {
    let start = rows.len();
    for (command, source) in [
        (
            "payday-super-deadline",
            include_str!("../../rust/payday-super.yaml"),
        ),
        (
            "tax-cashflow-overlay",
            include_str!("../../rust/tax-cashflow.yaml"),
        ),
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
    for terms in [
        json!({"payday":"2026-06-30","clearing_house_business_days":1}),
        json!({"payday":"2026-07-01","kind":"initial_contribution"}),
        json!({"payday":"2026-12-23","rejected_payment":true}),
        json!({"payday":"2026-07-01","clearing_house_business_days":9,
            "calendar":{"reviewed_from":"2026-07-01","reviewed_until":"2026-08-31","holidays":["2026-07-03"]}}),
    ] {
        rows.push(json!(["payday-super-deadline", terms, null]));
    }
    rows.push(json!(["tax-cashflow-overlay", {
        "operating_cashflow":{"2026-07":"9007199254740992.01","2026-08":"-0.005"},
        "opening_cash":"-0.015",
        "payroll_tax":[{"month":"2026-01","jurisdiction":"NSW","amount":18}],
        "payday_super":[{"payday":"2026-07-01","amount":"0.01"}],
        "payg_instalments":{"instalment_income":{"2026-07":1,"2026-08":2,"2026-09":3},
            "notified_amounts":{"2026-09":{"amount":44,"notified_on":"2026-10-12"}}},
        "fbt_instalments":[{"quarter_end":"2026-12","amount":50,"deferred_bas_payer":false,
            "channel":"agent","december_agent_date":true}]
    }, null]));
    assert_eq!(rows.len() - start, 53);
}

pub(super) fn payment_plans(rows: &mut Vec<Value>) {
    rows.push(json!([
        "payment-plan-estimate",
        include_str!("../../rust/payment-plan.yaml"),
        null
    ]));
    for (terms, due, first, frequency) in [
        ([4000, 350, 4000], "2026-01-05", "2026-01-06", "weekly"),
        ([10000, 2000, 3000], "2026-01-05", "2026-01-31", "monthly"),
        ([10000, 2000, 9000], "2026-12-30", "2027-01-01", "monthly"),
        ([10000, 2000, 3000], "2026-09-21", "2026-09-29", "weekly"),
        (
            [10000, 2000, 3000],
            "2026-09-21",
            "2026-09-29",
            "fortnightly",
        ),
    ] {
        let [amount_owed, upfront, instalment] = terms;
        rows.push(json!([
            "payment-plan-estimate",
            {"amount_owed":amount_owed,"due_date":due,"upfront":upfront,"upfront_on":due,
             "instalment":instalment,"first_instalment_on":first,"frequency":frequency},
            null
        ]));
    }
    rows.push(json!([
        "payment-plan-estimate",
        {"amount_owed":"1e25","due_date":"2026-09-21","upfront":1,"upfront_on":"2026-09-21",
         "instalment":"8e25","first_instalment_on":"2026-10-03"},
        null
    ]));
    let schedule = json!([
        {"period_label":"upfront","due_date":"2026-09-21","amount":2000.0,"gic_accrued":2.51,"closing_balance":8002.51},
        {"period_label":"instalment 1","due_date":"2026-10-21","amount":3000.0,"gic_accrued":74.94,"closing_balance":5077.45},
        {"period_label":"instalment 2","due_date":"2026-11-21","amount":3000.0,"gic_accrued":48.93,"closing_balance":2126.38},
        {"period_label":"instalment 3","due_date":"2026-12-21","amount":2145.91,"gic_accrued":19.53,"closing_balance":0.0}
    ]);
    for weeks in [0, 4] {
        rows.push(json!([
            "payment-plan-weekly-flows",
            {"window_start":"2026-09-28","weeks":weeks,"schedule":schedule},
            null
        ]));
    }
}
