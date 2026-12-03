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
    rows.push(json!([
        "cashflow",
        include_str!("../../rust/model.yaml"),
        null
    ]));
    for months in [1, 2, 11, 12, 13, 24, 36, 49, 120] {
        for count in [1, 2, 9, 19] {
            rows.push(json!(["cashflow", model(months, count), null]));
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
