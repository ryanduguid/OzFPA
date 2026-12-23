use std::process::Command;

use au_fpa_pack::{payroll_forecast_from_config, settlement_events_from_config};
use serde_json::{Value, json};

const EXAMPLE: &str = include_str!("payroll-forecast.yaml");

const CUSTOM: &str = "
months: ['2026-08', '2026-06', '2026-07']
roles: [{name: Planner, annual_salary: 120000}]
assumptions: {workers_comp_rate: 0, annual_leave_weeks: 0, lsl_accrual_pct: 0}
sg_table:
  reviewed_until: 2026-08-01
  entries:
    - {from: 2026-07-01, rate: 0.10}
    - {from: 2026-06-01, rate: 0.05}
    - {from: 2026-07-01, rate: 0.20}
    - {from: 2026-08-01, rate: 0.15}
payroll_tax_table:
  entries:
    - jurisdiction: ' nsw '
      from: 2026-06-01
      rate: 0.08
      annual_threshold: 120000
      annual_deduction: 60000
      annual_rate_ramp_width: 12000
";

#[test]
fn forecasts_employee_and_contractor_costs_over_their_employment_windows() {
    let source = EXAMPLE.replace(r#""2026-09"]"#, r#""2026-09", "2026-10"]"#);
    let rows = payroll_forecast_from_config(&source).unwrap();
    for (row, (gross, super_cost, comp, cash)) in rows.iter().zip([
        (12000.0, 1512.0, 252.0, 14364.0),
        (16000.0, 1992.0, 332.0, 18924.0),
        (16000.0, 1992.0, 332.0, 18924.0),
        (12000.0, 1512.0, 252.0, 14364.0),
    ]) {
        assert_eq!(row.payroll.gross_wages, gross);
        assert_eq!(row.payroll.bonuses, 600.0);
        assert_eq!(row.payroll.super_guarantee, super_cost);
        assert_eq!(row.payroll.payroll_tax, 0.0);
        assert_eq!(row.payroll.workers_comp, comp);
        assert_eq!(row.leave_provisions, 12000.0 * (4.0 / 52.0 + 0.017));
        assert_eq!(row.total_cash, cash);
        assert_eq!(row.total_cost, cash + row.leave_provisions);
    }
    assert_eq!(rows.len(), 4);
    let ineligible =
        payroll_forecast_from_config(&EXAMPLE.replace("eligible: true", "eligible: false"))
            .unwrap();
    assert_eq!(ineligible[1].payroll.super_guarantee, 1512.0);
    assert_eq!(ineligible[1].leave_provisions, rows[1].leave_provisions);
}

#[test]
fn applies_custom_rows_at_month_start_in_the_requested_order() {
    let rows = payroll_forecast_from_config(CUSTOM).unwrap();
    let totals = rows
        .iter()
        .map(|row| {
            (
                row.payroll.source_period.as_str(),
                row.payroll.super_guarantee,
                row.payroll.payroll_tax,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        totals,
        [
            ("2026-08", 1500.0, 520.0),
            ("2026-06", 500.0, 220.0),
            ("2026-07", 1000.0, 480.0)
        ]
    );
    let first_july = CUSTOM.replace(
        "from: 2026-07-01, rate: 0.10",
        "from: 2026-07-02, rate: 0.10",
    );
    let rows = payroll_forecast_from_config(&first_july).unwrap();
    assert_eq!(rows[2].payroll.super_guarantee, 2000.0);

    let flat = CUSTOM.replace("annual_rate_ramp_width: 12000", "annual_rate_ramp_width: 0");
    let rows = payroll_forecast_from_config(&flat).unwrap();
    assert_eq!(rows[1].payroll.payroll_tax, 440.0);
}

#[test]
fn rejects_interstate_sa_wages_across_the_horizon_for_registered_employers() {
    let source = "
months: ['2026-07', '2026-08']
roles:
  - {name: Analyst, annual_salary: 2000000, jurisdiction: SA, end_month: '2026-07'}
  - {name: Adviser, annual_salary: 2000000, jurisdiction: NSW, start_month: '2026-08'}
";
    assert!(
        payroll_forecast_from_config(source)
            .unwrap_err()
            .contains("wages in NSW, SA")
    );
    let unregistered = format!("{source}\nassumptions: {{payroll_tax_registered: false}}\n");
    let rows = payroll_forecast_from_config(
        &unregistered.replace("jurisdiction: NSW", "jurisdiction: Overseas"),
    )
    .unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| row.payroll.payroll_tax)
            .collect::<Vec<_>>(),
        [0.0, 0.0]
    );
    let vacant = source.replace(
        "name: Adviser, annual_salary: 2000000",
        "name: Adviser, annual_salary: 0",
    );
    assert_eq!(payroll_forecast_from_config(&vacant).unwrap().len(), 2);
}

#[test]
fn refuses_missing_or_unreviewed_rates_and_can_fall_back_from_empty_overrides() {
    for (case, error) in [
        ("months: ['2010-07']\nroles: []", "no rate effective"),
        ("months: ['2027-07']\nroles: []", "verified only to"),
        (
            "months: ['2025-06']\nroles: [{name: Planner, jurisdiction: VIC, annual_salary: 0}]",
            "no VIC payroll tax entry effective",
        ),
        (
            "months: ['2026-07']\nroles: [{name: Planner, jurisdiction: Unknown, annual_salary: 0}]",
            "unknown jurisdiction",
        ),
    ] {
        assert!(
            payroll_forecast_from_config(case)
                .unwrap_err()
                .contains(error),
            "{case}"
        );
    }
    let expired_tax = format!("{CUSTOM}\n").replace(
        "payroll_tax_table:",
        "payroll_tax_table:\n  reviewed_until: 2026-07-31",
    );
    assert!(
        payroll_forecast_from_config(&expired_tax)
            .unwrap_err()
            .contains("2026-07-31")
    );
    let empty = "
months: ['2026-07']
roles: [{name: Planner, annual_salary: 120000}]
sg_table: {reviewed_until: 1900-01-01, entries: []}
payroll_tax_table: {reviewed_until: 1900-01-01, entries: []}
";
    assert_eq!(
        payroll_forecast_from_config(empty).unwrap()[0]
            .payroll
            .super_guarantee,
        1200.0
    );
    assert!(
        payroll_forecast_from_config("months: []\nroles: []")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn rate_ramp_survives_an_overflowing_annual_run_rate() {
    for (salary, super_rate, threshold, deduction, width, expected) in [
        (1.7e308, 0.2, 1.5e308, 6.0e307, 1.0e308, 6.48e305),
        (f64::MAX, 0.0, f64::MAX, 0.0, 4.0e292, 3.737404607012547e305),
        (1.7e308, 0.2, 0.0, 0.0, 1.0e308, 1.7e306),
    ] {
        let case = json!({
            "months": ["2026-07"],
            "roles": [{"name": "Planner", "annual_salary": salary, "jurisdiction": "SA"}],
            "sg_table": {"entries": [{"from": "2026-01-01", "rate": super_rate}]},
            "payroll_tax_table": {"entries": [{
                "from": "2026-01-01", "jurisdiction": "SA", "rate": 0.1,
                "annual_threshold": threshold, "annual_deduction": deduction,
                "annual_rate_ramp_width": width,
            }]},
        });
        let rows = payroll_forecast_from_config(&case.to_string()).unwrap();
        assert!((rows[0].payroll.payroll_tax / expected - 1.0).abs() < 1e-14);
        assert!(rows[0].total_cash.is_finite());
    }
}

#[test]
fn validates_inputs_and_refuses_non_finite_forecasts() {
    for (fields, error) in [
        ("name: '    ', annual_salary: 1", "name"),
        ("name: Planner, annual_salary: -1", "annual_salary"),
        ("name: Planner, annual_salary: 1, fte: 1.1", "fte"),
        (
            "name: Planner, annual_salary: 1, bonus_pct: -1",
            "bonus_pct",
        ),
        (
            "name: Planner, annual_salary: 1, start_month: '2026-08', end_month: '2026-07'",
            "start_month must not follow",
        ),
        (
            "name: Planner, annual_salary: 1, contractor: true",
            "sg_eligible",
        ),
        (
            "name: Planner, annual_salary: 1, end_month: '2026-07-01'",
            "expected a YYYY-MM month",
        ),
        (
            "name: Planner, annual_salary: 1e308, bonus_pct: 100",
            "monthly payroll tax wages",
        ),
    ] {
        let case = format!("months: ['2026-07']\nroles: [{{{fields}}}]\n");
        assert!(
            payroll_forecast_from_config(&case)
                .unwrap_err()
                .contains(error),
            "{case}"
        );
    }
    for (case, error) in [
        (
            EXAMPLE.replace(r#""2026-08""#, r#""2026-07""#),
            "duplicate payroll month",
        ),
        (
            EXAMPLE.replace(r#""2026-08""#, r#""2026-13""#),
            "expected a YYYY-MM month",
        ),
        (
            format!("{EXAMPLE}\nassumptions: {{annual_leave_weeks: -1}}"),
            "annual_leave_weeks",
        ),
        (
            format!("{EXAMPLE}\nassumptions: {{workers_comp_rate: .inf}}"),
            "workers_comp_rate",
        ),
        (
            CUSTOM.replace("rate: 0.10", "rate: -0.10"),
            "super guarantee rate",
        ),
        (
            CUSTOM.replace("annual_deduction: 60000", "annual_deduction: -1"),
            "annual_deduction",
        ),
        (
            format!("{EXAMPLE}\nassumptions: {{annual_leave_weeks: 1e308}}"),
            "total payroll cost",
        ),
    ] {
        assert!(
            payroll_forecast_from_config(&case)
                .unwrap_err()
                .contains(error),
            "{case}"
        );
    }
}

#[test]
fn commands_emit_whole_forecasts_that_feed_payroll_settlement() {
    let example =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("rust/payroll-forecast.yaml");
    let output = Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
        .arg("payroll-forecast")
        .arg(example)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(rows, json!(payroll_forecast_from_config(EXAMPLE).unwrap()));
    let config = json!({
        "payroll": [rows[0]],
        "paydays": ["2026-07-10"],
        "payg_withholding_rate_assumption": 0.0,
        "due_dates": [
            {"component":"super_guarantee", "obligation_date":"2026-07-10", "due_date":"2026-07-17"},
            {"component":"workers_comp", "obligation_date":"2026-07-31", "due_date":"2026-08-14"},
        ],
    });
    let events = settlement_events_from_config(&config.to_string()).unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(
        events.iter().map(|event| event.amount).sum::<f64>(),
        14364.0
    );
}

#[test]
fn applies_nt_deduction_taper_and_refuses_interstate_nt_wages() {
    let months = [
        "2026-07", "2026-08", "2026-09", "2026-10", "2026-11", "2026-12", "2027-01", "2027-02",
        "2027-03", "2027-04", "2027-05", "2027-06",
    ];
    for (annual_wages, want_tax) in [
        (2_500_000.0, 0.0),
        (2_500_008.0, 0.66),
        (3_000_000.0, 41_250.0),
        (4_500_000.0, 165_000.0),
        (7_499_988.0, 412_499.01),
        (7_500_000.0, 412_500.0),
        (7_500_012.0, 412_500.66),
    ] {
        let case = json!({
            "months": months,
            "roles": [{"name": "Team", "annual_salary": annual_wages / 1.12, "jurisdiction": "NT"}],
        });
        let rows = payroll_forecast_from_config(&case.to_string()).unwrap();
        let total: f64 = rows.iter().map(|r| r.payroll.payroll_tax).sum();
        assert!(
            (total - want_tax).abs() < 0.01,
            "{annual_wages}: {total} vs {want_tax}"
        );
    }
    let mixed = "months: ['2026-07', '2026-08']\nroles:\n  - {name: Darwin, annual_salary: 2000000, jurisdiction: NT, end_month: '2026-07'}\n  - {name: Sydney, annual_salary: 2000000, jurisdiction: NSW, start_month: '2026-08'}\n";
    assert!(
        payroll_forecast_from_config(mixed)
            .unwrap_err()
            .contains("wages in NSW, NT")
    );
}

#[test]
fn matches_the_annual_worksheets_or_refuses_wages_above_a_taper_or_further_rate() {
    let months = [
        "2026-07", "2026-08", "2026-09", "2026-10", "2026-11", "2026-12", "2027-01", "2027-02",
        "2027-03", "2027-04", "2027-05", "2027-06",
    ];
    let fixture: Value = serde_json::from_str(include_str!(
        "../tests/fixtures/payroll_tax_worksheets.json"
    ))
    .unwrap();
    let cases = fixture["results"].as_array().unwrap();
    assert_eq!(cases.len(), 48);
    let mut refused = 0;
    for case in cases {
        let state = case["jurisdiction"].as_str().unwrap();
        let wages = case["annual_wages"].as_f64().unwrap();
        let config = json!({
            "months": months,
            "roles": [{"name": "Team", "annual_salary": wages / 1.12, "jurisdiction": state}],
        });
        let limit = match state {
            "VIC" => 3_000_000.0,
            "QLD" => 1_300_000.0,
            "WA" => 1_000_000.0,
            "TAS" => 2_000_000.0,
            _ => f64::INFINITY,
        };
        let result = payroll_forecast_from_config(&config.to_string());
        if wages > limit {
            let error = result.unwrap_err();
            let reason = format!("{state} payroll tax on annual wages above ${limit} needs");
            assert!(error.contains(&reason), "{case}: {error}");
            refused += 1;
        } else {
            let total: f64 = result.unwrap().iter().map(|r| r.payroll.payroll_tax).sum();
            assert_eq!(
                format!("{total:.2}"),
                case["total"].as_str().unwrap(),
                "{case}"
            );
        }
    }
    assert_eq!(refused, 19);
}

#[test]
fn refuses_wages_in_two_jurisdictions() {
    let config = json!({
        "months": ["2026-07"],
        "roles": [
            {"name": "Brisbane", "annual_salary": 3_000_000.0 / 1.12, "jurisdiction": "QLD"},
            {"name": "Sydney", "annual_salary": 3_000_000.0 / 1.12, "jurisdiction": "NSW"},
        ],
    });
    assert!(
        payroll_forecast_from_config(&config.to_string())
            .unwrap_err()
            .contains("wages in NSW, QLD pass $1200000 a year in 2026-07")
    );
}

#[test]
fn small_interstate_wages_bear_no_tax_up_to_the_lowest_threshold() {
    let config = |queensland: f64| {
        json!({
            "months": ["2026-07", "2026-08"],
            "roles": [
                {"name": "Perth", "annual_salary": 500_000.0 / 1.12, "jurisdiction": "WA"},
                {"name": "Brisbane", "annual_salary": queensland / 1.12, "jurisdiction": "QLD",
                 "start_month": "2026-08"},
            ],
        })
        .to_string()
    };
    let rows = payroll_forecast_from_config(&config(500_000.0)).unwrap();
    assert!(rows.iter().all(|row| row.payroll.payroll_tax == 0.0));
    let error = payroll_forecast_from_config(&config(500_012.0)).unwrap_err();
    assert!(error.contains("wages in QLD, WA pass $1000000 a year in 2026-08"));
    assert!(error.contains("removes payroll tax in every jurisdiction"));
}

#[test]
fn refuses_act_and_nt_wages_above_an_unmodelled_rate() {
    for (state, month, limit, monthly_tax) in [
        ("ACT", "2026-07", 20_000_000.0, Some(102_656.25)),
        ("ACT", "2026-06", 50_000_000.0, Some(274_000.0)),
        ("NT", "2026-07", 99_999_999.0, Some(458_333.33)),
        ("NT", "2026-06", 100_000_000.0, None),
    ] {
        let forecast = |wages: f64| {
            let config = json!({
                "months": [month],
                "roles": [{"name": "Team", "annual_salary": wages / 1.12, "jurisdiction": state}],
            });
            payroll_forecast_from_config(&config.to_string())
        };
        let tax = forecast(limit).unwrap()[0].payroll.payroll_tax;
        assert!(
            (tax - monthly_tax.unwrap_or(458_333.33)).abs() < 0.01,
            "{state} {month}: {tax}"
        );
        let above = forecast(limit + 1.0);
        if monthly_tax.is_some() {
            assert!(
                above
                    .unwrap_err()
                    .contains(&format!("{state} payroll tax on annual wages above"))
            );
        } else {
            assert!(above.is_ok());
        }
    }
}

#[test]
fn nt_taper_validates_rate_and_survives_overflow() {
    let bad_taper =
        format!("{CUSTOM}\n").replace("annual_rate_ramp_width: 12000", "deduction_taper_rate: 1.5");
    assert!(
        payroll_forecast_from_config(&bad_taper)
            .unwrap_err()
            .contains("deduction_taper_rate")
    );
    for (threshold, deduction, expected) in [
        (1.5e308, None, 3.7125e305),
        (0.0, Some(1.0e307), (1.7e308 / 12.0) * 1.2 * 0.055),
    ] {
        let overflow = json!({
            "months": ["2026-07"],
            "roles": [{"name": "Planner", "annual_salary": 1.7e308, "jurisdiction": "NT"}],
            "sg_table": {"entries": [{"from": "2026-01-01", "rate": 0.2}]},
            "payroll_tax_table": {"entries": [{
                "from": "2026-01-01", "jurisdiction": "NT", "rate": 0.055,
                "annual_threshold": threshold, "annual_deduction": deduction,
                "deduction_taper_rate": 0.5,
            }]},
        });
        let rows = payroll_forecast_from_config(&overflow.to_string()).unwrap();
        assert!((rows[0].payroll.payroll_tax / expected - 1.0).abs() < 1e-14);
    }
}

#[test]
fn reviewed_until_keeps_its_accepted_dates_and_refusals() {
    let forecast = |table: &str, reviewed_until: &str| {
        let (sg, tax) = if table == "sg_table" {
            (reviewed_until, "2027-06-30")
        } else {
            ("2027-06-30", reviewed_until)
        };
        payroll_forecast_from_config(&format!(
            "months: ['2026-07', '2026-08']
roles: [{{name: Planner, annual_salary: 144000, jurisdiction: VIC}}]
sg_table: {{reviewed_until: {sg}, entries: [{{from: 2020-07-01, rate: 0.12}}]}}
payroll_tax_table: {{reviewed_until: {tax}, entries: [{{jurisdiction: VIC, from: 2020-07-01, rate: 0.05, annual_threshold: 1000}}]}}"
        ))
    };
    for table in ["sg_table", "payroll_tax_table"] {
        for text in [
            "2027-06-30",
            "2027-6-30",
            "' 2027 - 06- 30 '",
            "+2027-6-30",
            "+12026-07-01",
            "+262142-12-31",
            "null",
        ] {
            assert_eq!(forecast(table, text).unwrap().len(), 2, "{table} {text}");
        }
        for (text, message) in [
            ("2026-7-1", "verified only to 2026-07-01;"),
            ("'26-07-01'", "verified only to 0026-07-01;"),
            ("'-2026-07-01'", "verified only to -2026-07-01;"),
            ("'20270630'", "input contains invalid characters"),
            ("'2027/06/30'", "input contains invalid characters"),
            ("'2027-x'", "input contains invalid characters"),
            ("2027-06-30T00:00:00", "trailing input"),
            ("2027-06-31", "input is out of range"),
            ("2027-02-29", "input is out of range"),
            ("2027-13-01", "input is out of range"),
            ("2027-00-10", "input is out of range"),
            ("2027-12-32", "input is out of range"),
            ("'2026-182'", "input is out of range"),
            ("'+262143-01-01'", "input is out of range"),
            ("'+99999999999999999999-01-01'", "input is out of range"),
            ("''", "premature end of input"),
            ("'2027-06'", "premature end of input"),
            ("'2027-06-'", "premature end of input"),
            (
                "20270630",
                "invalid type: integer `20270630`, expected a formatted date string",
            ),
            // Too early for the calendar to hold.
            (
                "'-12026-07-01'",
                "-12026-07-01 is outside years -9999 to 9999",
            ),
        ] {
            let error = forecast(table, text).unwrap_err();
            assert!(error.contains(message), "{table} {text}: {error}");
        }
    }
}
