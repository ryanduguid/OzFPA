use serde_json::{Value, json};

fn channels(count: usize) -> Vec<Value> {
    (0..count)
        .map(|i| {
            json!({
                "name":format!("Channel {i}"), "annual_revenue":1000.0 + 39.5 * i as f64,
                "growth_rate":(i as f64 - 2.0)/29.0, "cogs_pct":(i+1) as f64/25.0,
                "seasonality": [4,3,5,2,1,1,2,3,6,2,1,2]
            })
        })
        .collect()
}

fn model(months: usize, count: usize) -> Value {
    let mut doc = json!({
        "name":"Canal Books", "start_month":"2026-02", "horizon_months":months,
        "channels":channels(count), "tax_rate":0.25, "da_monthly":1.5, "capex_monthly":4.2,
        "opex":[{"name":"Shop","kind":"fixed","monthly_amount":55},
                {"name":"Freight","kind":"variable","pct_of_revenue":0.17}],
        "debt":[{"name":"Lease","kind":"term_loan","annual_rate":0.08,"opening_balance":90,"monthly_principal":22},
                {"name":"Overdraft","kind":"loc","annual_rate":0.06,"opening_balance":50}],
        "opening_balances":{"cash":-200,"ar":20,"ap":0,"inventory":0,"nol":40},
        "working_capital":{"dso_days":12,"dpo_days":0,"dio_days":0}
    });
    if count > 1 {
        doc["start_month"] = json!("2026-07");
        doc["income_tax"] = json!({"forecast_losses_deductible":true,"payments":{"2026-07":-8.11}});
    }
    if count > 2 {
        doc["opening_balances"]["inventory"] = json!(12.0);
        doc["working_capital"] = json!({
            "dpo_days":0,"dio_days":14,"inventory_basis":"replenishment",
            "collection_profile":[0.1,0.6,0.24],"opening_ar_collection_profile":[0.8,0.2],
            "bad_debt_share":0.06,"write_off_after_months":months%5
        });
    }
    doc
}

pub(super) fn models(rows: &mut Vec<Value>) {
    for (command, source) in [
        (
            "collection-profile",
            include_str!("../../rust/profile.yaml"),
        ),
        ("three-way", include_str!("../../rust/statements.yaml")),
        (
            "monthly-settlement",
            include_str!("../../rust/settlement.yaml"),
        ),
        ("bas-schedule", include_str!("../../rust/bas.yaml")),
        ("monthly-gst", include_str!("../../rust/monthly-gst.yaml")),
        (
            "gst-weekly-flows",
            include_str!("../../rust/gst-weekly.yaml"),
        ),
        (
            "weekly-settlement",
            include_str!("../../rust/weekly-settlement.yaml"),
        ),
    ] {
        rows.push(json!([command, source, null]));
    }
    let mut events = Vec::new();
    for (i, component) in [
        "net_wages",
        "payg_withholding",
        "super_guarantee",
        "payroll_tax",
        "workers_comp",
    ]
    .iter()
    .enumerate()
    {
        for (start, end) in [
            ("2026-05", "2026-05"),
            ("2026-06", "2026-07"),
            ("2026-07", "2026-07"),
            ("2026-12", "2027-01"),
            ("2027-03", "2027-07"),
        ] {
            events.push(json!({
                "component":component, "source_period":start, "obligation_date":format!("{start}-05"),
                "due_date":format!("{end}-21"), "cash_date":format!("{end}-15"), "amount":(i+2) as f64 / 7.0
            }));
        }
    }
    rows.push(json!(["monthly-settlement", {"start_month":"2026-07","horizon_months":9,"payroll":events}, null]));
    for weeks in [1, 52] {
        rows.push(json!(["weekly-settlement", {"window_start":"2026-07-09","weeks":weeks,"payroll":events}, null]));
    }
    rows.push(json!(["monthly-gst", {
        "gst":{"gst_rate":0.15,"taxable_sales_pct":0.34,"creditable_purchases_pct":0.53},
        "revenue":{"2026-12":217.23,"2027-01":-32.556},
        "purchases":{"2026-12":-56.7,"2027-01":543.668}},
        null]));
    rows.push(json!(["monthly-gst", {"gst":{},"revenue":{},"purchases":{}}, null]));
    let schedule = [
        json!({"period_label":"2027Q2","nominal_due_date":"2027-02-28","due_date":"2027-03-02","amount":-7.89}),
        json!({"period_label":"2027Q2","nominal_due_date":"2027-02-28","due_date":"2027-03-02","amount":6.0}),
        json!({"period_label":"2026-12","nominal_due_date":"2027-02-21","due_date":"2027-02-22","amount":0.0}),
    ];
    rows.push(json!(["gst-weekly-flows", {"window_start":"2027-02-22","schedule":schedule},null]));
    rows.push(json!(["gst-weekly-flows", {
        "window_start":"2027-02-22","weeks":4,"schedule":schedule,"expected_receipt_on":{"2027Q2":"2027-03-22"}},
        null]));
    for mut gst in [
        json!({}),
        json!({"bas_cycle":"monthly"}),
        json!({"lodgment_channel":"online"}),
        json!({"lodgment_channel":"agent"}),
        json!({"bas_cycle":"monthly", "lodgment_channel":"agent","december_agent_date":true,"gst_rate":0.05}),
    ] {
        gst["taxable_sales_pct"] = json!(0.37);
        gst["creditable_purchases_pct"] = json!(0.63);
        let mut entity = model(9, 2);
        entity["opening_balances"]["gst_payable"] = json!(-19.8);
        let doc = json!({"entity":entity,"gst":gst,"payroll":events});
        rows.push(json!(["three-way", doc, null]));
        let net = json!({"2026-12":-12.35,"2027-01":56.7,"2027-02":-4.91,"2027-03":0.11});
        rows.push(json!(["bas-schedule",{"gst":gst,"net_gst":net},null]));
    }
    rows.push(json!([
        "cashflow",
        include_str!("../../rust/model.yaml"),
        null
    ]));
    for months in [1, 2, 11, 12, 13, 24, 36, 49, 120] {
        for count in [1, 2, 9, 19] {
            rows.push(json!(["cashflow", model(months, count), null]));
            rows.push(json!(["schedules", model(months, count), null]));
            rows.push(json!(["three-way", {"entity":model(months, count)}, null]));
        }
    }
    for count in [1, 2, 9, 19] {
        let first = if count == 1 { "2026-02" } else { "2026-07" };
        for shift in [
            (first, "2027-01", 77.35),
            ("2027-01", first, 53.25),
            ("2026-12", "2027-01", -10.1),
            (first, first, 50.0),
        ] {
            rows.push(json!(["cashflow", model(24, count), shift]));
        }
    }
}
