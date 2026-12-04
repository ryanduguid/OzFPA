use std::collections::BTreeSet;
use std::process::Command;

use au_fpa_pack::{
    LodgmentChannel as Channel, PaygDueRule, PaygWithholder as Withholder, PayrollBusinessCalendar,
    PayrollDueRules, PayrollHolidayCalendar, payroll_tax_due_date, settlement_events_from_config,
    super_guarantee_due_date,
};
use chrono::{Days, NaiveDate};
use serde_json::{Value, json};

const SAMPLE: &str = include_str!("payroll-due-rules.yaml");

fn day(input: &str) -> NaiveDate {
    NaiveDate::parse_from_str(input, "%Y-%m-%d").unwrap()
}

#[test]
fn super_moves_a_quarterly_deadline_and_counts_days_after_a_payday() {
    let calendar = PayrollHolidayCalendar {
        reviewed_from: day("2024-07-28"),
        reviewed_until: day("2027-07-09"),
        holidays: BTreeSet::from([day("2026-12-25"), day("2026-12-28"), day("2027-01-01")]),
    };
    for (payday, due) in [
        ("2024-06-14", "2024-07-29"),
        ("2026-06-30", "2026-07-28"),
        ("2026-07-01", "2026-07-10"),
        ("2026-12-24", "2027-01-07"),
        ("2027-06-30", "2027-07-09"),
    ] {
        assert_eq!(
            super_guarantee_due_date(day(payday), &calendar),
            Ok(day(due))
        );
    }
    assert!(
        super_guarantee_due_date(day("2027-07-01"), &calendar)
            .unwrap_err()
            .contains("exceeds reviewed super")
    );
}

#[test]
fn super_checks_calendar_coverage_for_every_counted_day() {
    let mut calendar = PayrollHolidayCalendar {
        reviewed_from: day("2026-07-03"),
        reviewed_until: day("2026-07-31"),
        holidays: BTreeSet::new(),
    };
    assert!(
        super_guarantee_due_date(day("2026-07-01"), &calendar)
            .unwrap_err()
            .contains("2026-07-02")
    );
    calendar.reviewed_from = day("2026-07-01");
    calendar.reviewed_until = day("2026-07-09");
    assert!(
        super_guarantee_due_date(day("2026-07-01"), &calendar)
            .unwrap_err()
            .contains("2026-07-10")
    );

    struct CalendarWithoutCoverage;
    impl PayrollBusinessCalendar for CalendarWithoutCoverage {
        fn add_business_days(&self, day: NaiveDate, _: u32) -> Result<NaiveDate, String> {
            Ok(day + Days::new(1))
        }

        fn check_horizon(&self, day: NaiveDate) -> Result<(), String> {
            Err(format!("missing coverage for {day}"))
        }
    }
    assert_eq!(
        super_guarantee_due_date(day("2026-07-01"), &CalendarWithoutCoverage),
        Err("missing coverage for 2026-07-02".into())
    );
}

#[test]
fn payroll_tax_respects_published_dates_december_and_june_rules() {
    for (jurisdiction, obligation, due) in [
        (" tas ", "2026-10-31", "2026-11-07"),
        ("NSW", "2026-10-31", "2026-11-09"),
        ("TAS", "2018-06-30", "2018-07-23"),
        ("TAS", "2026-05-31", "2026-06-08"),
        ("SA", "2026-12-01", "2027-01-14"),
        ("QLD", "2026-12-31", "2027-01-14"),
        ("WA", "2027-06-30", "2027-07-21"),
        ("NT", "2026-07-31", "2026-08-21"),
    ] {
        assert_eq!(
            payroll_tax_due_date(jurisdiction, day(obligation)),
            Ok(day(due))
        );
    }
    assert!(
        payroll_tax_due_date("NSW", day("2027-07-01"))
            .unwrap_err()
            .contains("exceeds reviewed payroll tax")
    );
    assert!(
        payroll_tax_due_date("unknown", day("2026-10-31"))
            .unwrap_err()
            .contains("unknown jurisdiction")
    );
}

#[test]
fn payg_applies_the_lodgment_channel_only_to_eligible_periods() {
    use Channel::{Agent, Online, Original};
    use Withholder::{Medium, Small};

    for (withholder, deferred, channel, december, payday, due) in [
        (Small, false, Original, false, "2026-07-03", "2026-10-21"),
        (Small, true, Original, false, "2026-07-03", "2026-10-28"),
        (Small, true, Online, false, "2026-07-03", "2026-11-11"),
        (Small, true, Agent, false, "2026-07-03", "2026-11-25"),
        (Medium, true, Agent, false, "2026-08-05", "2026-09-21"),
        (Medium, true, Agent, false, "2026-09-10", "2026-11-25"),
        (Small, false, Agent, true, "2026-10-12", "2027-02-22"),
        (Medium, false, Agent, true, "2026-12-17", "2027-02-22"),
    ] {
        let rule = PaygDueRule {
            withholder,
            deferred_bas_payer: deferred,
            channel,
            december_agent_date: december,
        };
        assert_eq!(rule.due_date(day(payday)), Ok(day(due)), "{rule:?}");
    }
    let rule = PaygDueRule {
        withholder: Small,
        deferred_bas_payer: true,
        channel: Agent,
        december_agent_date: false,
    };
    assert!(
        rule.due_date(day("2027-06-15"))
            .unwrap_err()
            .contains("no recorded agent date")
    );
}

#[test]
fn rejects_unsupported_or_incomplete_rules_when_needed() {
    for (case, error) in [
        (
            SAMPLE.replace("withholder: medium", "withholder: large"),
            "large withholders",
        ),
        (
            SAMPLE.replace("false}", "true, channel: online}"),
            "use a lodgment channel",
        ),
        (
            SAMPLE.replace("false}", "true, channel: agent, december_agent_date: true}"),
            "deferred BAS payer",
        ),
        (
            SAMPLE.replace("false}", "false, december_agent_date: true}"),
            "only with the agent",
        ),
        (
            SAMPLE.replace("payroll_tax: TAS", "payroll_tax: XX"),
            "unknown jurisdiction",
        ),
        (
            SAMPLE.replace("reviewed_from: 2026-06-01", "reviewed_from: 2026-09-01"),
            "must not follow",
        ),
        (SAMPLE.replace("\n    holidays: []", ""), "holidays"),
        (
            SAMPLE.replace(
                "due_dates:\n  - {component: workers_comp, obligation_date: 2026-06-30, due_date: 2026-07-15}\n",
                "",
            ),
            "workers_comp has costs but no due rule",
        ),
    ] {
        let actual = settlement_events_from_config(&case).unwrap_err();
        assert!(actual.contains(error), "expected {error:?}, got {actual:?}");
    }
    let rules = PayrollDueRules::default();
    assert_eq!(rules.due_date("workers_comp", day("2026-06-30")), Ok(None));
}

#[test]
fn settlement_uses_an_explicit_date_before_the_configured_policy() {
    let sample =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("rust/payroll-due-rules.yaml");
    let output = Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
        .arg("settlement-events")
        .arg(sample)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        events,
        json!(settlement_events_from_config(SAMPLE).unwrap())
    );
    let check = |period: &str, component: &str, due: &str, cash: &str| {
        let rows = events.as_array().unwrap();
        let row = rows
            .iter()
            .find(|row| row["source_period"] == period && row["component"] == component)
            .unwrap();
        assert_eq!(row["due_date"], due);
        assert_eq!(row["cash_date"], cash);
    };
    check("2026-06", "super_guarantee", "2026-07-28", "2026-07-26");
    check("2026-07", "super_guarantee", "2026-07-10", "2026-07-08");
    check("2026-06", "workers_comp", "2026-07-15", "2026-07-15");
    check("2026-06", "payroll_tax", "2026-07-21", "2026-07-21");
    check("2026-07", "payg_withholding", "2026-08-21", "2026-08-21");

    let mut config: Value = yaml_serde::from_str(SAMPLE).unwrap();
    config["due_dates"].as_array_mut().unwrap().push(json!({
        "component": "super_guarantee", "obligation_date": "2026-07-01", "due_date": "2026-07-14",
    }));
    let events = settlement_events_from_config(&config.to_string()).unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.component == "super_guarantee"
                && event.obligation_date == day("2026-07-01")
                && event.due_date == day("2026-07-14"))
    );

    config["due_rules"]["payg_withholding"]["withholder"] = json!("large");
    let dates = config["due_dates"].as_array_mut().unwrap();
    dates.extend([
        json!({"component": "payg_withholding", "obligation_date": "2026-06-30", "due_date": "2026-07-07"}),
        json!({"component": "payg_withholding", "obligation_date": "2026-07-01", "due_date": "2026-07-08"}),
    ]);
    let events = settlement_events_from_config(&config.to_string()).unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.component == "payg_withholding"
                && event.obligation_date == day("2026-07-01")
                && event.due_date == day("2026-07-08"))
    );
    config["due_dates"].as_array_mut().unwrap().pop();
    assert!(
        settlement_events_from_config(&config.to_string())
            .unwrap_err()
            .contains("large withholders")
    );
}
