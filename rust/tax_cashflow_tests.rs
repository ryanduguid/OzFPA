use au_fpa_pack::{build_tax_cashflow_overlay as overlay, payday_super_deadline as deadline};

const SAMPLE: &str = include_str!("tax-cashflow.yaml");
const MONTH: &str = "operating_cashflow: {2026-07: 1}";

#[test]
fn both_commands_output_the_complete_library_result() {
    for (command, file, expected) in [
        (
            "tax-cashflow-overlay",
            "tax-cashflow.yaml",
            serde_json::to_value(overlay(SAMPLE).unwrap()).unwrap(),
        ),
        (
            "payday-super-deadline",
            "payday-super.yaml",
            serde_json::to_value(deadline(include_str!("payday-super.yaml")).unwrap()).unwrap(),
        ),
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
            .arg(command)
            .arg(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("rust")
                    .join(file),
            )
            .output()
            .unwrap();
        assert!(output.status.success() && output.stderr.is_empty());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
            expected
        );
    }
}

#[test]
fn payroll_keeps_the_weekend_adjusted_nominal_date_and_the_local_authority() {
    for state in ["NSW", "VIC", "QLD", "WA", "SA", "TAS", "ACT", "NT"] {
        let result = overlay(&format!(
            "{MONTH}\npayroll_tax: [{{month: 2026-01, jurisdiction: {state}, amount: 1}}]"
        ))
        .unwrap();
        let row = &result.obligations[0];
        assert_eq!(row.jurisdiction, state);
        assert!(!row.source_citation.is_empty());
        if state == "NSW" {
            assert_eq!(row.nominal_due_date.to_string(), "2026-02-09");
            assert_eq!(row.due_date, row.nominal_due_date);
        }
    }
}

#[test]
fn quoted_exponents_and_wide_integers_retain_their_value() {
    let result = overlay("operating_cashflow: {2026-07: '18446744073709551616', 2026-08: '1.555e3', 2026-09: '-.0001', 2026-10: '1e-99999'}").unwrap();
    assert_eq!(
        result.periods["2026-08"].closing_cash.to_string(),
        "18446744073709553171.00"
    );
    assert_eq!(
        result.periods["2026-09"].net_cashflow_after_tax.to_string(),
        "-0.00"
    );
    assert_eq!(
        result.periods["2026-10"].operating_cashflow.to_string(),
        "0.00"
    );
}

#[test]
fn monthly_bas_assumptions_change_the_payment_period() {
    let result = overlay(&format!(
        "{MONTH}\nbas_net_gst: {{2026-06: -3.255}}\ngst_assumptions: {{bas_cycle: monthly}}"
    ))
    .unwrap();
    assert_eq!(
        result.periods["2026-07"].taxes["bas_gst"].to_string(),
        "-3.26"
    );
    assert_eq!(result.obligations[0].period_label, "2026-06");
}

#[test]
fn all_obligations_reconcile_by_cash_month_and_keep_unmapped_items() {
    let result = overlay(SAMPLE).unwrap();
    assert_eq!(result.obligations.len(), 11);
    let outside = &result.unmapped_obligations;
    assert_eq!(outside.len(), 1);
    assert_eq!(outside[0].obligation_type, "fbt_instalment");
    assert_eq!(outside[0].amount.cents(), 8500);
    let mut balance = 1_000_000;
    for (key, row) in &result.periods {
        assert_eq!(row.taxes.len(), 8);
        let payments: i128 = result
            .obligations
            .iter()
            .filter(|item| {
                format!("{:04}-{:02}", item.cash_date.year(), item.cash_date.month()) == *key
            })
            .map(|item| item.amount.cents())
            .sum();
        assert_eq!(row.total_tax_cashflow.cents(), payments);
        balance += row.operating_cashflow.cents() - payments;
        assert_eq!(row.closing_cash.cents(), balance);
    }
    assert_eq!(balance, 4_221_458);
    assert_eq!(
        result.periods["2027-02"].taxes["payday_super"].cents(),
        20010
    );
    assert_eq!(
        result.periods["2027-05"].taxes["fbt_return"].to_string(),
        "-50.01"
    );
    assert_eq!(result.periods["2027-06"].fy_quarter, "Q4 FY2027");
    let company = &result.obligations[0];
    assert_eq!(company.nominal_due_date.to_string(), "2027-02-28");
    assert_eq!(company.due_date.to_string(), "2027-03-02");
    let risk = result
        .obligations
        .iter()
        .find(|item| item.statutory_breach_risk)
        .unwrap();
    assert_eq!(risk.due_date.to_string(), "2027-04-01");
    assert_eq!(risk.cash_date.to_string(), "2027-04-12");
    for item in &result.obligations {
        assert!(!item.source_citation.is_empty());
        assert!(item.source_url.starts_with("https://"));
    }
}

#[test]
fn dates_use_state_holidays_and_each_months_weekend_policy() {
    let result = overlay(&format!(
        "{MONTH}
payroll_tax:
  - {{month: 2027-05, jurisdiction: ' wa ', amount: 2}}
  - {{month: 2027-05, jurisdiction: QLD, amount: 3}}
  - {{month: 2026-10, jurisdiction: TAS, amount: 4}}"
    ))
    .unwrap();
    let dates: Vec<_> = result
        .unmapped_obligations
        .iter()
        .map(|r| (r.jurisdiction.as_str(), r.due_date.to_string()))
        .collect();
    assert_eq!(
        dates,
        [
            ("TAS", "2026-11-07".into()),
            ("QLD", "2027-06-07".into()),
            ("WA", "2027-06-08".into())
        ]
    );
}

#[test]
fn cents_round_once_per_item_before_aggregation_and_keep_equal_keys_in_order() {
    let result = overlay(
        "opening_cash: '-0.005'
operating_cashflow: {2026-08: '-1e-99999999', 2026-07: '9007199254740992.01'}
payday_super:
  - {payday: 2026-07-01, amount: '0.004999999999999999999999999999999999'}
  - {payday: 2026-07-01, amount: '0.005'}
  - {payday: 2026-07-01, amount: '0.005'}",
    )
    .unwrap();
    assert_eq!(result.obligations[0].amount.cents(), 0);
    assert_eq!(
        result.periods["2026-07"].total_tax_cashflow.to_string(),
        "0.02"
    );
    assert_eq!(
        result.periods["2026-08"].operating_cashflow.to_string(),
        "-0.00"
    );
    assert_eq!(
        result.periods["2026-08"].closing_cash.to_string(),
        "9007199254740991.98"
    );
}

#[test]
fn late_notice_replaces_both_dates_and_an_empty_month_still_reports_all_categories() {
    let result = overlay(&format!(
        "{MONTH}
payg_instalments:
  instalment_income: {{2026-07: 1, 2026-08: 2, 2026-09: 3}}
  notified_amounts: {{2026-09: {{amount: 8, notified_on: 2026-10-10}}}}"
    ))
    .unwrap();
    let late = &result.unmapped_obligations[0];
    assert_eq!(late.nominal_due_date.to_string(), "2026-10-31");
    assert_eq!(late.due_date.to_string(), "2026-11-02");
    let row = &result.periods["2026-07"];
    assert_eq!(row.taxes.len(), 8);
    assert_eq!(row.closing_cash.to_string(), "1.00");
}

#[test]
fn receipt_deadline_survives_rejection_and_the_lag_cannot_move_cash_before_payday() {
    let d = deadline(include_str!("payday-super.yaml")).unwrap();
    assert_eq!(d.due_date.to_string(), "2026-10-14");
    assert_eq!(d.cash_initiation_date.to_string(), "2026-10-12");
    assert_eq!(d.expected_receipt_date.unwrap().to_string(), "2026-10-16");
    assert!(d.statutory_breach_risk);
    let missing = deadline("payday: 2026-07-01\nrejected_payment: true").unwrap();
    assert!(missing.statutory_breach_risk && missing.expected_receipt_date.is_none());
    let late = deadline("payday: 2026-07-01\nclearing_house_business_days: 8").unwrap();
    assert_eq!(late.cash_initiation_date, late.payday);
    assert!(late.statutory_breach_risk);
    let old = deadline("payday: 2026-06-30").unwrap();
    assert_eq!(old.business_days, 0);
    assert_eq!(old.due_date.to_string(), "2026-07-28");
    assert!(!old.statutory_breach_risk);
}

#[test]
fn calendar_override_applies_to_super_only() {
    let custom =
        "calendar: {reviewed_from: 2026-07-01, reviewed_until: 2026-08-31, holidays: [2026-07-02]}";
    let d = deadline(&format!("payday: 2026-07-01\n{custom}")).unwrap();
    assert_eq!(d.due_date.to_string(), "2026-07-13");
    let result = overlay(&format!("{MONTH}\n{custom}
payday_super: [{{payday: 2026-07-01, amount: 2}}]
fbt_instalments: [{{quarter_end: 2026-12, amount: 1, deferred_bas_payer: false, channel: agent, december_agent_date: true}}]")).unwrap();
    assert_eq!(result.obligations[0].due_date, d.due_date);
    assert_eq!(
        result.unmapped_obligations[0].nominal_due_date.to_string(),
        "2027-02-21"
    );
}

#[test]
fn refuses_unreviewed_dates_and_impossible_returns() {
    for terms in [
        "payday: 2026-06-30\nkind: initial_contribution",
        "payday: 2027-07-01",
        "payday: 2026-07-01\nreturned_on: 2026-07-02",
        "payday: 2026-07-01\nrejected_payment: true\nreturned_on: 2026-06-30",
        "payday: 2026-07-01\nrejected_payment: true\nreturned_on: 2026-07-10\nresubmitted_on: 2026-07-09",
        "payday: 2026-07-01\nrejected_payment: true\nresubmitted_on: 2027-09-01",
        "payday: 2026-07-01\nclearing_house_business_days: -1",
        "payday: 2026-07-01\nclearing_house_business_days: 9999",
        "payday: 2026-07-01\ncalendar: {reviewed_from: 2026-07-01, reviewed_until: 2026-07-31, holidays: null}",
        "payday: 2026-07-01\ncalendar: {reviewed_from: 2026-07-01, reviewed_until: 2026-07-31, holidays: [2026-7-1]}",
        "payday: 2026-07-01\nclearing_house_business_days: true",
        "payday: 2026-07-01\nkind: initial",
        "payday: 2026-07-01\nunknown: 1",
        "payday: 2026-07-01\ncalendar: {reviewed_from: 2026-07-01, reviewed_until: 2026-07-05, holidays: []}",
    ] {
        assert!(deadline(terms).is_err(), "{terms}");
    }
}

#[test]
fn rejects_ambiguous_money_missing_months_and_invalid_obligations() {
    for source in [
        "operating_cashflow: {}",
        "operating_cashflow: {2026-07: 1, 2026-09: 2}",
        "operating_cashflow: {2026-07: 1, 2026-07: 2}",
        "operating_cashflow: {2026-07: true}",
        "operating_cashflow: {2026-07: 9007199254740992.01}",
        "operating_cashflow: {2026-07: 18446744073709551616}",
        "operating_cashflow: {2026-07: -.0001}",
        "operating_cashflow: {2026-07: 1e-99999}",
        "operating_cashflow: {2026-07: 1.555e3}",
        "operating_cashflow: {2026-07: 'NaN'}",
        "operating_cashflow: {2026-07: '1e99999999'}",
        "operating_cashflow: {2026-07: '99999999999999999999999999.995'}",
        "opening_cash: '99999999999999999999999999.99'\noperating_cashflow: {2026-07: 1}",
        "opening_cash: '99999999999999999999999999.99'\noperating_cashflow: {2026-07: '0.01'}",
    ] {
        assert!(overlay(source).is_err(), "{source}");
    }
    for field in [
        "payday_super: null",
        "payday_super: [{payday: 2026-07-01, amount: 1e-99999}]",
        "payday_super: [{payday: 2026-07-01, amount: 1.555e3}]",
        "payday_super: [{payday: 2026-07-01, amount: '-0.001'}]",
        "payday_super: [{payday: 2026-07-01, amount: 1, extra: 0}]",
        "payg_withholding: [{payday: 2026-07-01, amount: 2, withholder: large}]",
        "payroll_tax: [{month: 2026-07, jurisdiction: NZ, amount: 2}]",
        "company_tax: [{income_year: 2028, category: self_preparing_other, amount: 2}]",
        "fbt_returns: [{fbt_year: 2028, amount: 1}]",
        "fbt_instalments: [{quarter_end: 2026-08, amount: 1}]",
        "fbt_instalments: [{quarter_end: 2026-09, amount: 1, december_agent_date: true}]",
        "gst_assumptions: {}",
        "extra: []",
    ] {
        assert!(overlay(&format!("{MONTH}\n{field}")).is_err(), "{field}");
    }
}

// Due dates payday-super-checker 1.0.1 reported for every 2026-27 weekday payday.
#[test]
fn every_2026_27_weekday_payday_matches_the_payday_checker() {
    let table = include_str!("../tests/fixtures/payday-super-due-dates-2026-27.csv");
    let mut rows = 0;
    for line in table.lines().skip(1) {
        let cells: Vec<_> = line.split(',').collect();
        for (kind, expected) in [("usual", cells[1]), ("initial_contribution", cells[2])] {
            let d = deadline(&format!("payday: {}\nkind: {kind}", cells[0])).unwrap();
            let dates: Vec<_> = std::iter::once(&d.due_date)
                .chain(&d.later_possible_due_dates)
                .map(ToString::to_string)
                .collect();
            assert_eq!(dates.join(" "), expected, "{} {kind}", cells[0]);
            assert_eq!(d.cash_initiation_date, d.due_date);
        }
        rows += 1;
    }
    assert_eq!(rows, 261);
}

#[test]
fn unresolved_days_plan_cash_early_and_keep_the_later_dates() {
    let d = deadline("payday: 2026-12-18\nclearing_house_business_days: 2").unwrap();
    assert_eq!(d.due_date.to_string(), "2026-12-31");
    assert_eq!(d.cash_initiation_date.to_string(), "2026-12-29");
    assert_eq!(d.expected_receipt_date, Some(d.due_date));
    assert!(!d.statutory_breach_risk);
    let later: Vec<_> = d
        .later_possible_due_dates
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(later, ["2027-01-04", "2027-01-05"]);

    let supplied = deadline(
        "payday: 2026-12-18\ncalendar: {reviewed_from: 2026-07-01, reviewed_until: 2027-06-30, holidays: []}",
    )
    .unwrap();
    assert_eq!(supplied.due_date.to_string(), "2026-12-29");
    assert!(supplied.later_possible_due_dates.is_empty());

    let result = overlay(
        "operating_cashflow: {2026-12: 0, 2027-01: 0}\npayday_super: [{payday: 2026-12-18, amount: 750}]",
    )
    .unwrap();
    let row = &result.obligations[0];
    assert_eq!(row.cash_date.to_string(), "2026-12-31");
    assert!(row.notes.ends_with(
        "This is the earliest possible due date. It could instead be 2027-01-04 or 2027-01-05, because the law \
         does not settle whether every day counted is a business day."
    ));
}
