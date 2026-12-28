use serde_json::{Value, json};

pub(super) fn forecasts(rows: &mut Vec<Value>) {
    let sample = include_str!("../../rust/payroll-forecast.yaml");
    rows.push(json!(["payroll-forecast", sample, null]));
    for state in ["NSW", "VIC", "QLD", "WA", "SA", "TAS", "ACT", "NT"] {
        let salaries = match state {
            "VIC" => [0, 900_000, 3_500_000, 12_000_000],
            "QLD" => [0, 1_500_000, 7_000_000, 12_000_000],
            "WA" => [0, 1_500_000, 4_000_000, 8_000_000],
            "TAS" => [0, 1_500_000, 2_500_000, 5_000_000],
            _ => [0, 900_000, 1_600_000, 3_600_000],
        };
        for salary in salaries {
            let case = json!({
                "months": ["2026-06", "2027-06", "2026-07"],
                "roles": [{"name": "Planner", "annual_salary": salary, "fte": 0.9,
                           "bonus_pct": 0.07, "jurisdiction": state}],
            });
            rows.push(json!(["payroll-forecast", case, null]));
        }
    }
    for salary in [3_000_000, 7_500_000] {
        let case = json!({
            "months": ["2026-07", "2027-06"],
            "roles": [{"name": "Darwin", "annual_salary": salary, "jurisdiction": "NT"}],
        });
        rows.push(json!(["payroll-forecast", case, null]));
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

fn schedule(month: &str, payday: Option<&str>, component: &str, policy: Value) -> Value {
    let mut value = json!({
        "payroll": [{"source_period": month, "gross_wages": 0, "bonuses": 0,
                     "super_guarantee": 0, "payroll_tax": 0, "workers_comp": 0}],
        "paydays": payday.into_iter().collect::<Vec<_>>(),
        "payg_withholding_rate_assumption": 0.2,
        "due_rules": {},
    });
    let line = if component == "payg_withholding" {
        "gross_wages"
    } else {
        component
    };
    value["payroll"][0][line] = json!(100.0);
    value["due_rules"][component] = policy;
    json!(["settlement-events", value, null])
}

pub(super) fn dates(rows: &mut Vec<Value>) {
    let sample = include_str!("../../rust/payroll-due-rules.yaml");
    rows.push(json!(["settlement-events", sample, null]));
    let mut override_dates: Value = yaml_serde::from_str(sample).unwrap();
    override_dates["due_dates"].as_array_mut().unwrap().push(json!({
        "component": "super_guarantee", "obligation_date": "2026-07-01", "due_date": "2026-07-14",
    }));
    rows.push(json!(["settlement-events", override_dates.clone(), null]));
    override_dates["due_rules"]["payg_withholding"]["withholder"] = json!("large");
    override_dates["due_dates"].as_array_mut().unwrap().extend([
        json!({"component": "payg_withholding", "obligation_date": "2026-06-30", "due_date": "2026-07-07"}),
        json!({"component": "payg_withholding", "obligation_date": "2026-07-01", "due_date": "2026-07-08"}),
    ]);
    rows.push(json!(["settlement-events", override_dates, null]));
    for state in ["NSW", "VIC", "QLD", "WA", "SA", "TAS", "ACT", "NT"] {
        for month in ["2018-06", "2026-05", "2026-10", "2026-12", "2027-06"] {
            rows.push(schedule(month, None, "payroll_tax", json!(state)));
        }
    }
    for (payday, holidays) in [
        ("2024-06-14", &[][..]),
        ("2025-11-14", &[][..]),
        ("2026-06-30", &[][..]),
        ("2026-07-01", &[][..]),
        ("2026-10-02", &["2026-10-05"][..]),
        (
            "2026-12-24",
            &["2026-12-25", "2026-12-28", "2027-01-01"][..],
        ),
        ("2027-06-30", &[][..]),
    ] {
        rows.push(schedule(
            &payday[..7],
            Some(payday),
            "super_guarantee",
            json!({
                "reviewed_from": "2024-01-01", "reviewed_until": "2027-08-31", "holidays": holidays,
            }),
        ));
    }
    for (payday, category, deferred, channel, december) in [
        ("2026-07-03", "small", false, "original", false),
        ("2026-07-03", "small", true, "original", false),
        ("2026-07-03", "small", true, "online", false),
        ("2026-07-03", "small", true, "agent", false),
        ("2026-08-05", "medium", true, "agent", false),
        ("2026-09-10", "medium", true, "agent", false),
        ("2026-10-12", "small", false, "agent", true),
        ("2026-12-17", "medium", false, "agent", true),
        ("2027-02-15", "medium", false, "original", false),
        ("2027-06-15", "medium", false, "original", false),
    ] {
        rows.push(schedule(
            &payday[..7],
            Some(payday),
            "payg_withholding",
            json!({
                "withholder": category, "deferred_bas_payer": deferred, "channel": channel,
                "december_agent_date": december,
            }),
        ));
    }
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
