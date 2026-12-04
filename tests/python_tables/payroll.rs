use serde_json::{Value, json};

pub(super) fn forecasts(rows: &mut Vec<Value>) {
    let sample = include_str!("../../rust/payroll-forecast.yaml");
    rows.push(json!(["payroll-forecast", sample, null]));
    for state in ["NSW", "VIC", "QLD", "WA", "SA", "TAS", "ACT", "NT"] {
        for salary in [0, 900_000, 1_600_000, 3_600_000] {
            let case = json!({
                "months": ["2026-06", "2027-06", "2026-07"],
                "roles": [{"name": "Planner", "annual_salary": salary, "fte": 0.9,
                           "bonus_pct": 0.07, "jurisdiction": state}],
            });
            rows.push(json!(["payroll-forecast", case, null]));
        }
    }
    let custom = json!({
        "months": ["2026-08", "2026-07", "2026-06"],
        "roles": [{"name": "Planner", "annual_salary": 120000, "jurisdiction": " nsw "},
                  {"name": "Analyst", "annual_salary": 42000, "sg_eligible": false}],
        "assumptions": {"workers_comp_rate": 0.031, "annual_leave_weeks": 6, "lsl_accrual_pct": 0.022},
        "sg_table": {
            "reviewed_until": "2026-08-01",
            "entries": [{"from":"2026-07-01", "rate":0.10}, {"from":"2026-06-01", "rate":0.05},
                        {"from":"2026-07-01", "rate":0.20}, {"from":"2026-08-15", "rate":0.15}],
        },
        "payroll_tax_table": {
            "entries": [{"from":"2026-06-01", "jurisdiction": " nsw ", "rate":0.08,
                         "annual_threshold":120000, "annual_deduction":60000, "annual_rate_ramp_width":82000}],
        },
    });
    rows.push(json!(["payroll-forecast", custom, null]));
    rows.push(json!(["payroll-forecast", {"months": [], "roles": []}, null]));
    let unregistered = json!({
        "months": ["2026-07", "2026-09", "2026-08"],
        "roles": [{"name":"Planner", "annual_salary":120000, "jurisdiction":"SA"},
                  {"name":"Adviser", "annual_salary":96000, "contractor":true, "sg_eligible":false,
                    "jurisdiction":"Overseas", "start_month":"2026-08", "end_month":"2026-08"}],
        "assumptions": {"payroll_tax_registered":false},
    });
    rows.push(json!(["payroll-forecast", unregistered, null]));
}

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
