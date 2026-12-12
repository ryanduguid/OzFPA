use au_fpa_pack::{cash13, risk_week_actions};
use std::process::Command;

mod payroll_due_tests;
mod payroll_events_tests;
mod payroll_forecast_tests;
mod tax_cashflow_tests;

mod cash13_workbook_cli_tests;
mod dated_tests;
mod depreciation_tests;
mod invoice_tests;
mod mcp_tests;
mod model_tests;
mod monthly_tests;
mod output_manifest_tests;
mod portfolio_tests;
mod reporting_tests;
mod research_tests;
mod score_tests;
mod statement_tests;
mod tax_flow_tests;
mod tax_schedule_tests;
mod workspace_contract_tests;
mod workspace_data_tests;
mod xero_files_tests;

const BASE: &str = include_str!("example.yaml");
const CASES: &str = include_str!("scenarios.yaml");
const ACTIONS: &str = include_str!("actions.yaml");

#[test]
fn each_action_expires_at_the_original_receipt_or_payment_due_week() {
    let rows = risk_week_actions(ACTIONS).unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| (r.week, r.rank, r.amount, r.shortfall))
            .collect::<Vec<_>>(),
        [(1, 1, 200., 50.), (1, 2, 100., 50.), (2, 1, 200., 50.)]
    );
    assert_eq!(
        rows[1].detail,
        "Pay B to West on its due date, 2026-03-09 (week 2), not in week 1"
    );
    let on_time = ACTIONS.replace("02-27", "03-02").replace("03-09", "03-08");
    assert!(risk_week_actions(&on_time).unwrap().is_empty());
    let unplaced = ACTIONS.replace("02-27, week: 3", "02-27, week: null");
    assert_eq!(risk_week_actions(&unplaced).unwrap().len(), 1);
    let omitted = ACTIONS.replace("02-27, week: 3", "02-27");
    assert_eq!(risk_week_actions(&omitted).unwrap().len(), 1);
    let buffered = ACTIONS.replace(
        "weeks: 3",
        "weeks: 3\n  facility_limit: 100\n  headroom_buffer: 50",
    );
    assert!(risk_week_actions(&buffered).unwrap().is_empty());
    assert_eq!(
        risk_week_actions(&buffered.replace("buffer: 50", "buffer: 51")).unwrap()[0].shortfall,
        1.
    );
}

#[test]
fn cap_tied_actions_by_source_and_match_each_posting_once() {
    let input = "
forecast:
  opening_cash: -10
  window_start: 2026-01-01
  weeks: 3
  receipts:
    - {name: A, amount: 2.675, start_week: 2, recurrence: weekly}
    - {name: B, amount: 2.675, start_week: 3}
  disbursements: [{name: X, amount: 2.67, start_week: 1}]
receivables:
  - {invoice: 3, customer: C, amount: 2.67, due_on: 2025-12-31, week: 3}
  - {invoice: 1, customer: C, amount: 2.67, due_on: 2025-12-31, week: 2}
  - {invoice: 2, customer: C, amount: 2.67, due_on: 2025-12-31, week: 3}
payables:
  - {bill: X, payee: West, amount: 2.67, due_on: 2026-02-01, week: 1}";
    let rows = risk_week_actions(input).unwrap();
    assert_eq!(
        rows.iter()
            .filter(|r| r.week == 1)
            .map(|r| r.source.as_str())
            .collect::<Vec<_>>(),
        [
            "payables bill X",
            "receivables invoice 1",
            "receivables invoice 2"
        ]
    );
    assert!(
        risk_week_actions(&input.replace("invoice: 3", "invoice: '1'"))
            .unwrap_err()
            .contains("duplicate")
    );
    let missing = input.replace("name: B, amount: 2.675", "name: B, amount: 12");
    assert!(
        risk_week_actions(&missing)
            .unwrap_err()
            .contains("no remaining")
    );
}

#[test]
fn refuse_invalid_or_unmatched_rows_even_without_a_shortfall() {
    let safe = ACTIONS.replace("opening_cash: 50", "opening_cash: 500");
    for (old, new) in [
        ("window_start: 2026-03-02", ""),
        ("weeks: 3", "weeks: 0"),
        ("opening_cash: 500", "opening_cash: .inf"),
        ("start_week: 3", "start_week: 0"),
        ("customer: East", "customer: ' '"),
        ("invoice: A", "invoice: true"),
        ("invoice: A", "invoice: 2.5"),
        ("bill: B", "bill: ''"),
        ("payee: West", "payee: null"),
        ("East, amount: 200", "East, amount: 0"),
        ("East, amount: 200", "East, amount: .inf"),
        ("East, amount: 200", "East, amount: 201"),
        ("West, amount: 100", "West, amount: 99"),
        ("03-09, week: 1", "03-09, week: 0"),
        ("03-09, week: 1", "03-09, week: null"),
        ("02-27, week: 3", "02-27, week: 4"),
        ("02-27", "02-30"),
        ("receivables:", "unknown: 1\nreceivables:"),
    ] {
        assert!(risk_week_actions(&safe.replace(old, new)).is_err(), "{new}");
    }
    let large = safe.replace(
        "opening_cash: 500",
        "opening_cash: -1e308\n  facility_limit: 0\n  headroom_buffer: 1e308",
    );
    assert!(risk_week_actions(&large).unwrap_err().contains("shortfall"));
    let ok = run(&["risk-week-actions", "rust/actions.yaml"]);
    assert!(ok.status.success() && ok.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&ok.stdout).unwrap()[1]["action"],
        "pay on due date"
    );
    let bad = run(&["risk-week-actions", "rust/example.yaml"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty() && !bad.stderr.is_empty());
}

#[test]
fn delay_leaves_the_horizon() {
    let result = cash13(BASE, Some(CASES)).unwrap();
    let [base, late] = result.scenarios.as_slice() else {
        panic!()
    };
    assert_eq!(base.ending_cash, 200.0);
    assert_eq!(base.first_negative_week, None);
    assert_eq!(late.ending_cash, -400.0);
    assert_eq!(late.first_negative_week, Some(3));
    let facility = late.facility.as_ref().unwrap();
    assert_eq!(facility.min_headroom, -150.0);
    assert_eq!(facility.first_headroom_breach_week, Some(3));
    assert_eq!(facility.headroom_breach_weeks, [3]);
}

#[test]
fn ties_zero_and_exact_buffer() {
    let result = cash13(
        "opening_cash: 0\nfacility_limit: 50\nheadroom_buffer: 50",
        None,
    )
    .unwrap();
    assert_eq!(result.weekly.len(), 13);
    let low = &result.scenarios[0];
    assert_eq!(low.min_week, 1);
    assert!(low.negative_weeks.is_empty());
    assert!(
        low.facility
            .as_ref()
            .unwrap()
            .headroom_breach_weeks
            .is_empty()
    );
}

#[test]
fn preserve_binary_projection_order() {
    let result = cash13(
        "opening_cash: 0.3
disbursements:
  - {name: A, start_week: 1, amount: 0.1}
  - {name: B, start_week: 1, amount: 0.2}",
        None,
    )
    .unwrap();
    assert_eq!(result.scenarios[0].first_negative_week, Some(1));
    assert!(result.scenarios[0].facility.is_none());
    assert!(!serde_json::to_string(&result).unwrap().contains("headroom"));
}

#[test]
fn month_end_resets_after_leap_day_and_delay_moves_anchor() {
    let result = cash13(
        "opening_cash: 0
window_start: 2024-02-26
weeks: 7
receipts:
  - {name: A, start_week: 1, amount: 2, recurrence: monthly, anchor_date: 2000-01-31}
  - {name: A, start_week: 1, amount: 3, recurrence: quarterly, anchor_date: 2023-11-30}",
        Some("scenarios: [{name: Later, receipts: [{name: A, delay_weeks: 1}]}]"),
    )
    .unwrap();
    assert_eq!(result.weekly[0].receipts, 5.0);
    assert_eq!(result.weekly[4].receipts, 2.0);
    assert_eq!(result.scenarios[0].ending_cash, 7.0);
    assert_eq!(result.scenarios[1].ending_cash, 7.0);
}

#[test]
fn calendar_stops_at_last_representable_day() {
    let result = cash13(
        "opening_cash: 1
window_start: 9999-12-31
receipts: [{name: A, amount: 4, start_week: 1, recurrence: monthly, anchor_date: 9999-12-31}]",
        None,
    )
    .unwrap();
    assert_eq!(result.scenarios[0].ending_cash, 5.0);
}

#[test]
fn overrides_apply_to_all_matches_then_append_new_flows() {
    let result = cash13(
        "opening_cash: 100
weeks: 4
receipts:
  - {name: Rent, amount: 3, start_week: 1, recurrence: biweekly, end_week: 3}
  - {name: ' Rent ', amount: 4, start_week: 1}
disbursements: [{name: Rent, amount: 1, start_week: 1}]",
        Some(
            "scenarios:
  - name: ' Shift '
    opening_cash: -40
    receipts: [{name: Rent, delay_weeks: 1, amount_factor: 2}]
    add_receipts: [{name: Rent, amount: 1, start_week: 1}]
    add_disbursements: [{name: Fee, amount: 3, start_week: 1}]
    extra_receipts: {1: 4}
    extra_payments: {4: 2}",
        ),
    )
    .unwrap();
    assert_eq!(result.scenarios[0].ending_cash, 109.0);
    let change = &result.scenarios[1];
    assert_eq!(change.scenario, "Shift");
    assert_eq!(change.min_cash, -39.0);
    assert_eq!(change.ending_cash, -21.0);
    assert_eq!(change.negative_weeks, [1, 2, 3, 4]);
}

#[test]
fn invalid_forecasts_fail_before_output() {
    assert!(cash13("opening_cash: !estimate 1", None).is_err());
    assert!(cash13("[]", None).is_err());
    assert!(cash13("opening_cash: 1\nreceipts: null", None).is_err());
    assert!(cash13("opening_cash: 1\nwindow_start: 2024-1-2", None).is_err());
    assert!(cash13("opening_cash: 1\nwindow_start: null", None).is_ok());
    for bad in [
        "[]",
        "unknown: true",
        "opening_cash: 1",
        "weeks: 0",
        "weeks: 53",
        "weeks: true",
        "weeks: 1.0",
        "weeks: '2'",
        "facility_limit: -1",
        "headroom_buffer: 1",
        "headroom_buffer: .nan",
        "window_start: 0000-01-01",
        "receipts: [{name: ' ', amount: 1, start_week: 1}]",
        "receipts: [{name: A, amount: '1', start_week: 1}]",
        "receipts: [{name: A, amount: true, start_week: 1}]",
        "receipts: [{name: A, amount: -1, start_week: 1}]",
        "receipts: [{name: A, amount: 1, start_week: 0}]",
        "receipts: [{name: A, amount: 1, start_week: 2, end_week: 1}]",
        "receipts: [{name: A, amount: 1, start_week: 1, recurrence: monthly}]",
        "window_start: 2024-01-01\nreceipts: [{name: A, amount: 1, start_week: 1, recurrence: quarterly}]",
        "receipts: [{name: A, amount: 1, start_week: 1, anchor_date: 2024-01-01}]",
    ] {
        assert!(
            cash13(&format!("opening_cash: 1\n{bad}"), None).is_err(),
            "{bad}"
        );
    }
    for bad in [
        "opening_cash: .nan",
        "opening_cash: 1.0e308\nfacility_limit: 1.0e308",
    ] {
        assert!(cash13(bad, None).is_err(), "{bad}");
    }
}

#[test]
fn matching_names_uses_python_whitespace_on_both_sides() {
    let config = r#"opening_cash: 0
weeks: 1
receipts:
  - {name: A, amount: 100, start_week: 1}
  - {name: "\u001cA", amount: 100, start_week: 1}
disbursements: [{name: Rent, amount: 100, start_week: 1}]"#;
    let change = r#"scenarios: [{name: Stress, receipts: [{name: "A\u001f", amount_factor: 0}]}]"#;
    let result = cash13(config, Some(change)).unwrap();
    assert_eq!(result.scenarios[1].ending_cash, -100.0);
    assert_eq!(result.scenarios[1].negative_weeks, [1]);
    assert!(cash13(&config.replace(r"\u001cA", r"\u001c"), None).is_err());
}

#[test]
fn invalid_scenarios_reject_the_whole_batch() {
    assert!(cash13(BASE, Some("[]")).is_err());
    assert!(cash13(BASE, Some("scenarios: null")).is_err());
    assert!(cash13(BASE, Some("scenarios: [{name: A, extra_receipts: null}]")).is_err());
    for bad in [
        "{}",
        "scenarios: [{name: BASE}]",
        "scenarios: [{name: Stress, extra_payments: {1: 200, !x 1: 1}}]",
        "scenarios: [{name: Straße}, {name: STRASSE}]",
        "scenarios: [{name: A}, {name: B}, {name: C}, {name: D}]",
        "scenarios: [{name: A}, {name: B, receipts: [{name: Rent}]}]",
        "scenarios: [{name: A, receipts: [{name: Sales}, {name: Sales}]}]",
        "scenarios: [{name: A, receipts: [{name: Sales, amount_factor: 1.0e308}]}]",
        "scenarios: [{name: A, extra_payments: {1: 2, 1: 3}}]",
        "scenarios: [{name: A, extra_payments: {0: 2}}]",
        "scenarios: [{name: A, extra_receipts: {4: 2}}]",
        "scenarios: [{name: A, add_receipts: [{name: A, amount: 1, start_week: 1, recurrence: monthly, anchor_date: 2024-01-31}]}]",
    ] {
        assert!(cash13(BASE, Some(bad)).is_err(), "{bad}");
    }
}

#[test]
fn delays_cannot_overflow_the_calendar() {
    let config = "opening_cash: 1
window_start: 9999-12-31
receipts: [{name: A, amount: 2, start_week: 1, recurrence: monthly, anchor_date: 9999-12-31}]";
    for delay in [1, 100_000_000, u64::MAX] {
        let cases =
            format!("scenarios: [{{name: Late, receipts: [{{name: A, delay_weeks: {delay}}}]}}]");
        assert!(cash13(config, Some(&cases)).is_err());
    }
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn learning_cli_preserves_correction_history_and_reads_legacy_records() {
    use serde_json::Value;

    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let request = [
        "correction-record",
        root,
        "--slug",
        "warehouse-rent",
        "--type",
        "parametric",
        "--target",
        "Division---A",
        "--date",
        "2026-12-02",
        "--notes",
        "# Warehouse Rent",
        "--override-path",
        "expenses.0.amount",
        "--override-value",
        "12.5",
    ];
    let (first, second) = std::thread::scope(|scope| {
        let left = scope.spawn(|| run(&request));
        let right = scope.spawn(|| run(&request));
        (left.join().unwrap(), right.join().unwrap())
    });
    assert_ne!(
        first.status.success(),
        second.status.success(),
        "{first:?}, {second:?}"
    );
    let file = company.path().join(".fpa/corrections/warehouse-rent.md");
    let saved = std::fs::read_to_string(&file)
        .unwrap()
        .replace("\r\n", "\n");
    assert_eq!(
        saved,
        "---\ntype: parametric\ntarget: Division---A\nstatus: open\ndate: '2026-12-02'\noverride:\n  path: expenses.0.amount\n  value: 12.5\n---\n# Warehouse Rent\n"
    );
    let listed = run(&["correction-list", root, "--status", "open"]);
    let data: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(data["data"]["corrections"][0]["target"], "Division---A");
    let long_unicode = format!("{}café", "cash ".repeat(24));
    let correction_dir = company.path().join(".fpa/corrections");
    for (slug, target, expected) in [
        (
            "split-lines",
            "line 1\n\nline 2",
            "target: 'line 1\n\n\n  line 2'\n".to_owned(),
        ),
        (
            "split-unicode",
            &long_unicode,
            format!(
                "target: \"{}cash\\\n  \\ {}caf\\xE9\"\n",
                "cash ".repeat(14),
                "cash ".repeat(9)
            ),
        ),
    ] {
        assert!(
            run(&[
                "correction-record",
                root,
                "--slug",
                slug,
                "--type",
                "context",
                "--target",
                target,
                "--date",
                "2026-12-02",
            ])
            .status
            .success()
        );
        let contents = std::fs::read_to_string(correction_dir.join(format!("{slug}.md"))).unwrap();
        assert!(
            contents.replace("\r\n", "\n").contains(&expected),
            "{contents:?}"
        );
    }
    let context = run(&[
        "context-pack",
        root,
        "--task",
        "warehouse rent",
        "--category",
        "corrections",
    ]);
    let data: Value = serde_json::from_slice(&context.stdout).unwrap();
    assert_eq!(data["data"]["hit_count"], 1);
    assert!(
        data["data"]["pack"]
            .as_str()
            .unwrap()
            .contains("corrections/warehouse-rent.md")
    );
    let fallback = company.path().join(".fpa/decisions/ß-covenant.md");
    std::fs::write(&fallback, "Covenant evidence for the month.").unwrap();
    let context = run(&[
        "context-pack",
        root,
        "--task",
        "covenant",
        "--category",
        "decisions",
    ]);
    let data: Value = serde_json::from_slice(&context.stdout).unwrap();
    assert!(
        data["data"]["pack"]
            .as_str()
            .unwrap()
            .contains("## Ss Covenant")
    );
    assert_eq!(
        run(&["context-pack", root, "--task", "rent", "--limit", "0"])
            .status
            .code(),
        Some(2)
    );

    let legacy = company.path().join(".fpa/corrections/legacy.md");
    std::fs::write(
        &legacy,
        "---\nunknown: Café\ntype: context\ntarget: &flag no\ndate: '2026-12-02'\n---\n",
    )
    .unwrap();
    let listed = run(&["correction-list", root]);
    let error: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(error["error"]["type"], "invalid_correction");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("legacy.md")
    );
    assert_eq!(
        std::fs::read_to_string(&file)
            .unwrap()
            .replace("\r\n", "\n"),
        saved
    );
}

#[test]
fn learning_cli_validates_decisions_and_preserves_the_scorecard_on_failure() {
    use serde_json::Value;

    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let memory = company.path().join(".fpa");
    let experiments = memory.join("experiments/roll-forward.experiment.yaml");
    let proposal = "slug: roll-forward\ncreated: '2026-12-02'\nhypothesis: Retain the warehouse delivery schedule\n";
    std::fs::write(&experiments, proposal).unwrap();
    let listed = run(&["experiment-list", root, "--status", "draft"]);
    let data: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(data["data"]["experiments"][0]["slug"], "roll-forward");
    assert_eq!(data["data"]["experiments"][0]["snapshot"], Value::Null);
    std::fs::write(&experiments, format!("{proposal}status: accepted\n")).unwrap();
    let refused = run(&["experiment-list", root, "--status", "draft"]);
    let data: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(data["error"]["type"], "invalid_experiment");
    assert!(
        data["error"]["message"]
            .as_str()
            .unwrap()
            .contains("require a decision")
    );

    let forecast = "label: 2026-10\ncreated: '2026-11-01'\nassumptions: {}\npredicted: {cash: 10}\nscore:\n  fitness: 0.125\n  per_line: {ebitda: 0.025, cash: -0.01}\n  weights: {ebitda: 0.7, cash: 0.3}\n";
    std::fs::write(memory.join("forecasts/01.yaml"), forecast).unwrap();
    assert!(run(&["scorecard-render", root]).status.success());
    let card = memory.join("scorecard.md");
    let previous = std::fs::read(&card).unwrap();
    assert!(
        String::from_utf8_lossy(&previous)
            .contains("| 2026-10 | 0.1250 | ebitda +2.5%, cash -1.0% |")
    );
    for invalid in [
        forecast.replace("0.125", ".inf"),
        forecast.replace("'2026-11-01'", "2026-11-01"),
        forecast.replace("'2026-11-01'", "!!timestamp '2026-11-01'"),
        forecast.replace(
            "'2026-11-01'",
            "&when # publication date\n  !<tag:yaml.org,2002:timestamp> 2026-11-01",
        ),
        forecast.replace("assumptions: {}", "assumptions: {period: 2026-02-30}"),
        forecast.replace(
            "assumptions: {}",
            "assumptions: {period: 2026-11-01T15:00:00+24:00}",
        ),
    ] {
        std::fs::write(memory.join("forecasts/02.yaml"), invalid).unwrap();
        let refused = run(&["scorecard-render", root]);
        let data: Value = serde_json::from_slice(&refused.stdout).unwrap();
        assert_eq!(data["error"]["type"], "invalid_snapshot");
        assert_eq!(std::fs::read(&card).unwrap(), previous);
    }
    std::fs::write(
        memory.join("forecasts/02.yaml"),
        forecast.replace(
            "assumptions: {}",
            "assumptions: {period: !!timestamp &period 2026-11-01, previous: *period}",
        ),
    )
    .unwrap();
    assert!(run(&["scorecard-render", root]).status.success());
}

#[cfg(unix)]
#[test]
fn learning_cli_keeps_linked_records_outside_its_workspace() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().join("company");
    let root_text = root.to_str().unwrap();
    assert!(run(&["init", root_text]).status.success());
    let outside = company.path().join("outside.md");
    std::fs::write(
        &outside,
        "# Unregistered cargo receipt\nOutside company memory.",
    )
    .unwrap();
    let memory = root.join(".fpa");
    std::os::unix::fs::symlink(&outside, memory.join("decisions/linked.md")).unwrap();
    let context = run(&["context-pack", root_text, "--task", "unregistered"]);
    let data: serde_json::Value = serde_json::from_slice(&context.stdout).unwrap();
    assert_eq!(data["data"]["hit_count"], 0);
    let scorecard = memory.join("scorecard.md");
    std::fs::remove_file(&scorecard).unwrap();
    std::os::unix::fs::symlink(&outside, &scorecard).unwrap();
    assert_eq!(run(&["scorecard-render", root_text]).status.code(), Some(1));
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "# Unregistered cargo receipt\nOutside company memory."
    );
}

#[test]
fn entrypoint_cli_keeps_command_arguments_and_file_lists_separate() {
    use serde_json::{Value, json};

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let registry = folder.path().join(".fpa/models/entrypoints.yaml");
    std::fs::write(&registry, "schema_version: '1.0'\nentrypoints:\n- {name: saved, kind: report, description: Saved report, command: [python], working_directory: null}\n").unwrap();
    let legacy = run(&["entrypoint-list", root, "--kind", "report"]);
    assert!(legacy.status.success(), "{:?}", legacy);
    let data = serde_json::from_slice::<Value>(&legacy.stdout).unwrap();
    assert_eq!(data["data"]["entrypoints"][0]["working_directory"], ".");
    assert!(run(&["status", root]).status.success());
    let request = [
        "entrypoint-register",
        root,
        "--name",
        "weather",
        "--kind",
        "forecast",
        "--description",
        "Weather accounts",
        "--command-json",
        r#"["python", " forecast.py "]"#,
        "--working-directory",
        "models/./generated",
        "--input",
        "./weekly.yaml",
        "--input",
        "weekly.yaml",
        "--output",
        "./weekly.xlsx",
        "--output",
        "weekly.csv",
    ];
    let registered = run(&request);
    assert!(registered.status.success(), "{:?}", registered);
    let saved = &serde_json::from_slice::<Value>(&registered.stdout).unwrap()["data"]["entrypoint"];
    assert_eq!(saved["working_directory"], "models/generated");
    assert_eq!(saved["command"], json!(["python", "forecast.py"]));
    assert_eq!(saved["inputs"], json!(["weekly.yaml"]));
    assert_eq!(saved["outputs"], json!(["weekly.xlsx", "weekly.csv"]));
    let bytes = std::fs::read(&registry).unwrap();
    assert_eq!(run(&request).status.code(), Some(1));
    assert_eq!(std::fs::read(&registry).unwrap(), bytes);
    let output = run(&["entrypoint-list", root, "--kind", "forecast"]);
    assert!(output.status.success(), "{:?}", output);
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"]["entrypoints"][0],
        *saved
    );
    let mut replacement = request.to_vec();
    replacement.extend(["--kind", "report", "--overwrite"]);
    let updated = run(&replacement);
    assert!(updated.status.success(), "{:?}", updated);
    let data = serde_json::from_slice::<Value>(&updated.stdout).unwrap();
    assert_eq!(data["data"]["entrypoint_count"], 2);
    assert_eq!(data["data"]["entrypoint"]["kind"], "report");
    let output = run(&["entrypoint-list", root, "--kind", "forecast"]);
    let data = serde_json::from_slice::<Value>(&output.stdout).unwrap();
    assert_eq!(data["data"]["entrypoint_count"], 0);
}

#[test]
fn entrypoint_cli_refuses_invalid_metadata_before_writing() {
    use serde_json::Value;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let file = folder.path().join(".fpa/models/entrypoints.yaml");
    let before = std::fs::read(&file).unwrap();
    for (flag, value, message) in [
        (
            "--command-json",
            "[1]",
            "must be a non-empty JSON array of strings",
        ),
        (
            "--command-json",
            r#"["python", "  "]"#,
            "command arguments must not be empty",
        ),
        ("--description", "  ", "description must not be empty"),
        ("--input", "  ", "path must be a non-empty relative path"),
        ("--name", "Invalid name", "name must match"),
    ] {
        let result = run(&[
            "entrypoint-register",
            root,
            "--name",
            "weekly",
            "--kind",
            "forecast",
            "--description",
            "Build a weekly report",
            "--command-json",
            r#"["python", "report.py"]"#,
            flag,
            value,
        ]);
        assert_eq!(result.status.code(), Some(1));
        let error = &serde_json::from_slice::<Value>(&result.stdout).unwrap()["error"];
        assert_eq!(error["type"], "invalid_entrypoint");
        assert!(error["message"].as_str().unwrap().contains(message));
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }
}

#[test]
fn intake_cli_keeps_notes_and_records_casefolded_evidence() {
    use serde_json::{Value, json};

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    let call = |command, flags: &[&str]| {
        let mut args = vec![command, root];
        args.extend_from_slice(flags);
        let output = run(&args);
        assert!(output.status.success(), "{:?}", output);
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"].clone()
    };
    call("init", &["--business-name", "Weather Accounting"]);
    let file = folder.path().join(".fpa/intake.md");
    let before = b"---\rschema_version: '1.0'\rbusiness_name: Weather Accounting\r---\r# Notes\r\rKeep --- here.\r";
    std::fs::write(&file, before).unwrap();
    let record = |answer, confidence, source_type, source| {
        call(
            "intake-record",
            &[
                "--key",
                "business_model",
                "--answer",
                answer,
                "--source-type",
                source_type,
                "--confidence",
                confidence,
                "--source",
                source,
            ],
        )
    };

    assert_eq!(call("intake-next", &["--limit", "１"])["question_count"], 1);
    let rejected = run(&[
        "intake-record",
        root,
        "--key",
        "business_model",
        "--answer",
        "Sample",
        "--source-type",
        "inference",
        "--confidence",
        "bad",
        "--confidence",
        "0.8",
    ]);
    assert_eq!(rejected.status.code(), Some(2));
    let failure: Value = serde_json::from_slice(&rejected.stderr).unwrap();
    assert_eq!(
        failure["error"]["message"],
        "argument --confidence: invalid float value: 'bad'"
    );
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert_eq!(
        record("Straße tariffs", "1e-9", "external", "yes")["fact"]["confidence"],
        1e-9
    );
    let pending = call("intake-next", &["--limit", "1"]);
    assert_eq!(pending["questions"][0]["reason"], "confirm");
    let receipt = record("STRASSE TARIFFS", "０.７_０", "external", "quote: [B]");
    assert_eq!(receipt["fact"]["answer"], "Straße tariffs");
    assert_eq!(receipt["fact"]["sources"], json!(["yes", "quote: [B]"]));
    assert_eq!(receipt["next_question_count"], 2);
    let conflict = record("Forecasts", "0.6", "inference", "second survey");
    assert_eq!(conflict["fact"]["answer"], "Straße tariffs");
    assert_eq!(conflict["fact"]["alternatives"], json!(["Forecasts"]));
    let pending = call("intake-next", &["--limit", "1"]);
    assert_eq!(pending["questions"][0]["reason"], "conflict");
    let confirmed = record("Advisory", "nan", "user", "interview");
    assert_eq!(confirmed["fact"]["status"], "confirmed");
    assert_eq!(confirmed["fact"]["confidence"], 1.0);
    assert_eq!(confirmed["fact"]["alternatives"], json!([]));
    assert_eq!(call("status", &[])["next_question_count"], 2);
    let saved = std::fs::read_to_string(file).unwrap().replace("\r\n", "\n");
    assert!(saved.ends_with("# Notes\n\nKeep --- here.\n"));
}

#[test]
fn intake_cli_refuses_to_replace_unreadable_frontmatter() {
    use serde_json::Value;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let file = folder.path().join(".fpa/intake.md");
    let before = b"---\nbusiness_name: Weather Accounting\n# Missing separator\n";
    std::fs::write(&file, before).unwrap();
    let failed = run(&[
        "intake-record",
        root,
        "--key",
        "business_model",
        "--answer",
        "Advisory",
        "--source-type",
        "user",
    ]);
    assert_eq!(failed.status.code(), Some(1));
    let data = serde_json::from_slice::<Value>(&failed.stdout).unwrap();
    assert_eq!(data["error"]["type"], "invalid_intake_fact");
    assert!(
        data["error"]["message"]
            .as_str()
            .unwrap()
            .ends_with("missing closing frontmatter delimiter")
    );
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

#[test]
fn reconcile_source_returns_control_evidence_on_both_sides_of_the_half_cent_boundary() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    assert!(
        run(&["init", root, "--business-name", "Wexler McGill"])
            .status
            .success()
    );
    assert!(
        run(&[
            "source-register",
            root,
            "--source-id",
            "ledger",
            "--kind",
            "local_file",
            "--location",
            "accounts.csv",
            "--entity",
            "Wexler McGill",
            "--currency",
            "AUD",
            "--extraction-method",
            "synthetic",
        ])
        .status
        .success()
    );
    assert!(
        run(&[
            "mapping-register",
            root,
            "--source-id",
            "ledger",
            "--source-value",
            "Sales",
            "--target",
            "revenue",
        ])
        .status
        .success()
    );
    std::fs::write(
        folder.path().join("accounts.csv"),
        "Account,Amount\nSales,1750\n",
    )
    .unwrap();

    for (control, passed) in [("1750.005", true), ("1750.005000001", false)] {
        let expected = format!(r#"{{"revenue":{control}}}"#);
        let result = run(&[
            "reconcile-source",
            root,
            "--source-id",
            "ledger",
            "--expected-json",
            &expected,
        ]);
        assert_eq!(result.status.code(), Some(i32::from(!passed)));
        assert!(result.stderr.is_empty());
        let receipt: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(receipt["ok"], passed);
        assert_eq!(receipt["data"]["mapped_totals"]["revenue"], 1750.0);
        assert_eq!(
            receipt["data"]["variances"]["revenue"]["within_tolerance"],
            passed
        );
    }

    let result = run(&[
        "reconcile-source",
        root,
        "--source-id",
        "ledger",
        "--tolerance",
        "-.1",
    ]);
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty());
    let usage: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
    assert_eq!(
        usage["error"]["message"],
        "--tolerance must be non-negative"
    );

    std::fs::write(
        folder.path().join("months.csv"),
        "Account,Period,Amount\nSales,2026-01,1750\n",
    )
    .unwrap();
    for (flag, value, name) in [
        ("--tolerance", "NaN", "tolerance"),
        ("--abs-tolerance", "inf", "abs_tolerance"),
    ] {
        let result = run(&[
            "reconcile-source",
            root,
            "--source-id",
            "ledger",
            "--file",
            "months.csv",
            "--period-column",
            "Period",
            flag,
            value,
        ]);
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stderr.is_empty());
        let receipt: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(
            receipt["error"]["message"],
            format!("{name} must be finite")
        );
    }
}

#[test]
fn cash_export_cli_keeps_workspace_metadata_separate_from_file_paths() {
    let folder = tempfile::tempdir().unwrap();
    let metadata = folder.path().join("metadata");
    std::fs::create_dir(&metadata).unwrap();
    std::fs::write(
        folder.path().join("balance.csv"),
        "Code,Account,Amount\n090,Bank,25\n",
    )
    .unwrap();
    let invoke = |root: &std::path::Path, out: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
            .current_dir(folder.path())
            .arg("cash13-from-export")
            .arg(root)
            .args([
                "--balance-sheet=balance.csv",
                "--balance-sheet-date=2026-09-30",
                "--bank-account",
                "090",
                "--window-start",
                "2026W404",
                "--out",
            ])
            .arg(out)
            .output()
            .unwrap()
    };
    let regular = || invoke("metadata".as_ref(), "cash.yaml".as_ref());
    let result = regular();
    assert!(result.status.success(), "{result:?}");
    assert!(result.stderr.is_empty());
    let receipt: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(receipt["data"]["opening_cash"], 25.0);
    assert_eq!(receipt["data"]["window_start"], "2026-10-01");
    let path = folder.path().join("cash.yaml");
    let original = std::fs::read(&path).unwrap();
    let refused = regular();
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stderr.is_empty());
    let error: serde_json::Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(error["error"]["type"], "invalid_export");
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(std::fs::read_dir(metadata).unwrap().count(), 0);

    #[cfg(windows)]
    {
        let extended_root = std::fs::canonicalize(folder.path())
            .unwrap()
            .join("archive.");
        std::fs::create_dir(&extended_root).unwrap();
        let extended_file = extended_root.join("cash.yaml");
        let result = invoke(&extended_root, &extended_file);
        assert!(result.status.success(), "{result:?}");
        let receipt: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(receipt["root"], extended_root.to_str().unwrap());
        assert_eq!(
            receipt["data"]["config_path"],
            extended_file.to_str().unwrap()
        );
        assert_eq!(std::fs::read(extended_file).unwrap(), original);
    }
}

#[test]
fn verify_structure_reads_the_exported_file_without_changing_it() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("forecast.xlsx");
    let file = path.to_str().unwrap();
    for args in [
        &["verify-structure"][..],
        &["verify-structure", file],
        &["verify-structure", file, "extra"],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
    au_fpa_pack::model_to_excel(include_str!("model.yaml"), &path, None).unwrap();
    let original = std::fs::read(&path).unwrap();
    let result = run(&["verify-structure", file]);
    assert!(result.status.success(), "{result:?}");
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["passed"], true, "{report}");
    assert_eq!(report["failures"], serde_json::json!([]));
    assert!(report["checks_run"].as_u64().unwrap() > 100);
    assert_eq!(std::fs::read(path).unwrap(), original);
}

#[test]
fn exported_model_passes_the_formula_check_and_accepts_a_narrower_list() {
    let help = run(&["hardcode-report", "--help"]);
    assert!(help.status.success() && String::from_utf8_lossy(&help.stdout).contains("--allowed"));
    let missing = run(&["hardcode-report"]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Usage:"));
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("forecast.xlsx");
    au_fpa_pack::model_to_excel(include_str!("model.yaml"), &path, None).unwrap();
    let file = path.to_str().unwrap();
    let check = |options: &[&str]| {
        let result = run(&[&["hardcode-report", file][..], options].concat());
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "{result:?}"
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let clean = check(&[]);
    assert_eq!(clean["passed"], true, "{clean}");
    assert_eq!(clean["hardcodes"], serde_json::json!([]));
    let narrower = check(&["--sheet", "Model", "--allowed", "0,1"]);
    assert_eq!(check(&["--allowed", "0,-1"]), narrower);
    assert_eq!(narrower["passed"], false);
    assert_eq!(narrower["cells_checked"], clean["cells_checked"]);
    let hits = narrower["hardcodes"].as_array().unwrap();
    assert!(hits.iter().all(|hit| hit["in_formula"] == true));
    for expected in [12.0, 30.0, 4e-15] {
        assert!(hits.iter().any(|hit| hit["value"] == expected));
    }
    let all = check(&["--allowed", ""]);
    assert!(all["hardcodes"].as_array().unwrap().len() > hits.len());
    for options in [
        &["--sheet", "missing"][..],
        &["--allowed", "NaN"],
        &["--allowed", "1,bad"],
        &["--allowed"],
        &["--other", "1"],
    ] {
        let result = run(&[&["hardcode-report", file][..], options].concat());
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty() && !result.stderr.is_empty());
    }
}

#[test]
fn payment_plan_commands_read_their_inputs() {
    let estimate = run(&["payment-plan-estimate", "rust/payment-plan.yaml"]);
    assert!(estimate.status.success(), "{estimate:?}");
    assert!(estimate.stderr.is_empty());
    let estimate: serde_json::Value = serde_json::from_slice(&estimate.stdout).unwrap();
    assert_eq!(estimate["estimated_gic"], 145.91);

    let flows = run(&["payment-plan-weekly-flows", "rust/payment-plan.yaml"]);
    assert_eq!(flows.status.code(), Some(2));
    assert!(flows.stdout.is_empty());
    assert!(String::from_utf8_lossy(&flows.stderr).contains("unknown field"));
}

#[test]
fn revenue_bridge_reads_the_packaged_sample() {
    let result = run(&["price-volume-mix", "rust/price-volume-mix.yaml"]);
    assert!(result.status.success(), "{result:?}");
    assert!(result.stderr.is_empty());
    let json: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(json["total"], "-480.00");
    assert_eq!(json["lines"][0]["line"], "Assembly");
}

#[test]
fn analysis_commands_read_the_packaged_samples() {
    let read = |command, path| {
        let output = run(&[command, path]);
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty());
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };

    let lines = read("reconcile", "rust/reconciliation.yaml");
    assert_eq!(lines[0]["line"], "Revenue");
    assert_eq!(lines[1]["variance_pct"], -0.25);
    assert!(lines[2]["variance_pct"].is_null());
    let summary = read("variance-summary", "rust/reconciliation.yaml");
    assert_eq!(summary["largest_variance_line"], "Revenue");
    assert_eq!(summary["net_variance"], 2.0);

    let pnl = read("segment-pnl", "rust/segments.yaml");
    assert_eq!(pnl[1]["adjusted_ebitda"], -5.0);
    let rollup = read("segment-rollup", "rust/segments.yaml");
    assert_eq!(rollup["ebitda_margin"], 0.1);
    let channels = read("segment-channels", "rust/segments.yaml");
    assert_eq!(
        channels[0]["seasonality"],
        serde_json::to_value([1.0; 12]).unwrap()
    );
    assert_eq!(channels[1]["cogs_pct"], 0.65);

    let profitability = read("sku-profitability", "rust/sku.yaml");
    assert_eq!(profitability["rows"][0]["sku"], "Crystal case");
    assert_eq!(profitability["rows"][1]["sku"], "Case lining");
    assert_eq!(profitability["pareto_breakpoint"], 2);
}

#[test]
fn divestiture_commands_read_the_packaged_samples() {
    let sale = run(&["divest", "rust/divestiture.json"]);
    assert!(sale.status.success(), "{sale:?}");
    assert!(sale.stderr.is_empty());
    let sale: serde_json::Value = serde_json::from_slice(&sale.stdout).unwrap();
    assert_eq!(sale["index"][0], "2035-01");
    assert_eq!(sale["rows"][0][0], 80.0);
    assert_eq!(sale["rows"][1][0], 60.0);
    assert_eq!(sale["rows"][1][6], 2.0);
    assert_eq!(sale["rows"][1][16], 124.0);
    assert_eq!(sale["rows"][2][16], 134.25);

    let result = run(&["net-debt-to-ebitda", "rust/leverage.json"]);
    assert!(result.status.success(), "{result:?}");
    assert!(result.stderr.is_empty());
    assert_eq!(serde_json::from_slice::<f64>(&result.stdout).unwrap(), 0.35);
}

#[test]
fn leverage_rejects_ambiguous_forecast_cells() {
    let malformed = r#"{"forecast":{"monthly_index":true,"index":["2035-01"],"columns":["ebitda"],"rows":[[1,2]]},"debt_balance":6}"#;
    assert!(
        au_fpa_pack::net_debt_to_ebitda(malformed)
            .unwrap_err()
            .contains("one value per column")
    );
    let duplicate = r#"{"forecast":{"monthly_index":true,"index":["2035-01"],"columns":["ebitda","ebitda"],"rows":[[1,2]]},"debt_balance":6}"#;
    assert!(
        au_fpa_pack::net_debt_to_ebitda(duplicate)
            .unwrap_err()
            .contains("duplicate column")
    );
}

#[test]
fn divestiture_rejects_misspelled_carve_out_fields() {
    let config = include_str!("divestiture.json").replace("\"capex\": 2", "\"capeX\": 2");
    let error = au_fpa_pack::divest(&config).unwrap_err();
    assert!(error.contains("unknown field") && error.contains("capeX"));
}

#[test]
fn analysis_rejects_ambiguous_or_missing_input() {
    use au_fpa_pack::{
        reconcile_from_config, segment_channels_from_config, segment_pnl_from_config,
        sku_profitability_from_config,
    };
    let duplicate = "model: {Revenue: 1, Revenue: 2}\nactual: {Revenue: 1}";
    assert!(
        reconcile_from_config(duplicate)
            .unwrap_err()
            .contains("duplicate")
    );
    let tagged = "model: {Revenue: !amount 2}\nactual: {Revenue: 1}";
    assert!(
        reconcile_from_config(tagged)
            .unwrap_err()
            .contains("unsupported YAML tag")
    );
    assert!(
        segment_pnl_from_config("segments: null")
            .unwrap_err()
            .contains("null")
    );
    assert!(
        segment_channels_from_config("segments: []")
            .unwrap_err()
            .contains("cogs_pct")
    );
    assert!(
        sku_profitability_from_config("skus: null")
            .unwrap_err()
            .contains("null")
    );
}

#[test]
fn segment_reporting_does_not_need_channel_costs() {
    let config =
        "segments: [{name: Service, net_sales: 10, ebitda_margin: 0.25}]\ncogs_pct: pending";
    let pnl = au_fpa_pack::segment_pnl_from_config(config).unwrap();
    assert_eq!(pnl[0].profit.adjusted_ebitda, 2.5);
    let rollup = au_fpa_pack::segment_rollup_from_config(config).unwrap();
    assert_eq!(rollup.adjusted_ebitda, 2.5);
    let error = au_fpa_pack::segment_channels_from_config(config).unwrap_err();
    assert!(error.contains("cogs_pct"));
}

#[test]
fn segment_rollup_refuses_an_overflowing_derived_margin() {
    let segments =
        [1.5176469844453527e-05, 2.3345608348301634e-07].map(|net_sales| au_fpa_pack::Segment {
            name: "Synthetic".into(),
            net_sales,
            growth_rate: 0.0,
            ebitda_margin: f64::MAX,
        });
    let result = au_fpa_pack::roll_up_segments(&segments);
    assert_eq!(result.unwrap_err(), "ebitda_margin must be finite");
}

#[test]
fn variance_summary_preserves_a_net_amount_between_opposing_variances() {
    let model = [("First", 1e16), ("Middle", 1.0), ("Last", -1e16)]
        .map(|(line, amount)| (line.to_owned(), amount));
    let actual = model.each_ref().map(|(line, _)| (line.clone(), 0.0));
    let model = indexmap::IndexMap::from(model);
    let actual = indexmap::IndexMap::from(actual);
    let result = au_fpa_pack::variance_summary(&model, &actual, 0.01).unwrap();
    assert_eq!(result.net_variance, 1.0);
    assert!(au_fpa_pack::variance_summary(&model, &actual, f64::NAN).is_err());
}

#[test]
fn command_reads_both_files_and_reports_errors_without_partial_json() {
    for flag in ["--help", "-h", "--version"] {
        let result = run(&[flag]);
        assert!(result.status.success());
        assert!(!result.stdout.is_empty());
    }
    for args in [
        vec!["cash13", "rust/example.yaml"],
        vec![
            "cash13",
            "rust/example.yaml",
            "--scenarios",
            "rust/scenarios.yaml",
        ],
    ] {
        let result = run(&args);
        assert!(result.status.success(), "{result:?}");
        assert!(result.stderr.is_empty());
        let json: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(json["scenarios"][0]["ending_cash"], 200.0);
    }
    for args in [
        vec![],
        vec!["cash13", "missing.yaml"],
        vec!["cash13", "rust/example.yaml", "--wrong"],
        vec!["unknown", "rust/example.yaml"],
        vec![
            "cash13",
            "rust/example.yaml",
            "--scenarios",
            "rust/example.yaml",
        ],
    ] {
        let result = run(&args);
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
}
