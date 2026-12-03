use serde_json::{Value, json};

pub(super) fn events(rows: &mut Vec<Value>) {
    let source = include_str!("../../rust/payroll-events.yaml");
    rows.push(json!(["settlement-events", source, null]));
    let mut average: Value = yaml_serde::from_str(source).unwrap();
    average.as_object_mut().unwrap().remove("role_withholding");
    average["payg_withholding_rate_assumption"] = json!(0.18);
    average["payroll"][0]["bonuses"] = json!(120.0);
    rows.push(json!(["settlement-events", average, null]));

    let zero = one_role(0.0, "-0.00");
    rows.push(json!(["settlement-events", zero, null]));
    let large = one_role(1e30, "1e30");
    rows.push(json!(["settlement-events", large, null]));
    let grouped_decimal = one_role(1000.0, "  _١_٠_٠_٠.٠٠_  ");
    rows.push(json!(["settlement-events", grouped_decimal, null]));
    let mut withheld = one_role(0.005, "0.01");
    withheld["role_withholding"][0]["withholding"] = json!("0.01");
    withheld["due_dates"] = json!([
        {"component": "payg_withholding", "obligation_date": "2026-07-03", "due_date": "2026-07-10"}
    ]);
    rows.push(json!(["settlement-events", withheld, null]));
    let monthly_only = json!({
        "payroll": [{"source_period": "2028-02", "gross_wages": 0, "bonuses": 0,
                     "super_guarantee": 0, "payroll_tax": 12.3, "workers_comp": 0}],
        "paydays": [], "payg_withholding_rate_assumption": 0,
        "due_dates": [{"component": "payroll_tax", "obligation_date": "2028-02-29",
                       "due_date": "2028-03-07"}]
    });
    rows.push(json!(["settlement-events", monthly_only, null]));
}

fn one_role(gross: f64, earnings: &str) -> Value {
    json!({
        "payroll": [{"source_period": "2026-07", "gross_wages": gross, "bonuses": 0,
                     "super_guarantee": 0, "payroll_tax": 0, "workers_comp": 0}],
        "paydays": ["2026-07-03"],
        "role_withholding": [{"role_name": "Clerk", "payday": "2026-07-03",
                              "earnings": earnings, "withholding": "0"}],
    })
}
