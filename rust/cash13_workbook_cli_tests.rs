use std::{fs, path::Path};

use calamine::{Data, Reader, Xlsx, open_workbook};
use serde_json::Value;

use super::run;

const CONFIG: &str = "opening_cash: 100\nweeks: 3\nfacility_limit: 25\nheadroom_buffer: 10\n\
receipts: [{name: Sales, start_week: 1, amount: 50}]\n\
disbursements: [{name: Rent, start_week: 2, amount: 160}]\n";
const SCENARIOS: &str = "scenarios: [{name: Late, receipts: [{name: Sales, delay_weeks: 2}]}]\n";

#[test]
fn cash13_workbook_cli_writes_facility_and_comparison_cells() {
    let folder = tempfile::tempdir().unwrap();
    let config = folder.path().join("inputs.yaml");
    let scenario = folder.path().join("scenarios.yaml");
    let out = folder.path().join("nested").join("runway.XLSX");
    fs::write(&config, CONFIG).unwrap();
    fs::write(&scenario, SCENARIOS).unwrap();
    let arguments = [
        "cash13-workbook",
        config.to_str().unwrap(),
        out.to_str().unwrap(),
        "--scenarios",
        scenario.to_str().unwrap(),
    ];
    let output = run(&arguments);
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["weeks"], 3);
    assert_eq!(receipt["closing_cash"], -10.0);
    assert_eq!(receipt["runway"]["first_negative_week"], 2);
    assert_eq!(receipt["scenarios"][1]["scenario"], "Late");
    assert_eq!(receipt["scenarios"][1]["first_headroom_breach_week"], 2);
    let recorded = Path::new(receipt["workbook_path"].as_str().unwrap());
    assert_eq!(
        recorded.canonicalize().unwrap(),
        out.canonicalize().unwrap()
    );

    let mut workbook: Xlsx<_> = open_workbook(&out).unwrap();
    assert_eq!(workbook.sheet_names(), ["Forecast", "Scenarios"]);
    let comparison = workbook.worksheet_range("Scenarios").unwrap();
    assert_eq!(
        comparison.get((0, 8)),
        Some(&Data::String("ending_cash".into()))
    );
    assert_eq!(comparison.get((1, 5)), Some(&Data::Float(15.0)));
    assert_eq!(comparison.get((2, 1)), Some(&Data::Float(-60.0)));
    assert_eq!(comparison.get((2, 5)), Some(&Data::Float(-35.0)));
    assert_eq!(comparison.get((2, 7)), Some(&Data::String("2".into())));
    assert_eq!(comparison.get((2, 8)), Some(&Data::Float(-10.0)));
    assert_eq!(fs::read_to_string(&config).unwrap(), CONFIG);
    assert_eq!(fs::read_to_string(&scenario).unwrap(), SCENARIOS);
}

#[test]
fn cash13_workbook_cli_writes_drawn_debt_and_unused_credit_columns() {
    let folder = tempfile::tempdir().unwrap();
    let config = folder.path().join("debt.yaml");
    let out = folder.path().join("debt.xlsx");
    fs::write(
        &config,
        "opening_cash: 100\nweeks: 3\nfacility_limit: 500\nopening_drawn: 150\n\
         facility_draws: [{name: Line draw, amount: 200, start_week: 2}]\n\
         facility_repayments: [{name: Line repay, amount: 80, start_week: 3}]\n",
    )
    .unwrap();
    let output = run(&[
        "cash13-workbook",
        config.to_str().unwrap(),
        out.to_str().unwrap(),
    ]);
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    let mut workbook: Xlsx<_> = open_workbook(&out).unwrap();
    let forecast = workbook.worksheet_range("Forecast").unwrap();
    let headers: Vec<&str> = (0..10)
        .map(|col| match forecast.get((0, col)) {
            Some(Data::String(text)) => text.as_str(),
            other => panic!("unexpected header at col {col}: {other:?}"),
        })
        .collect();
    assert_eq!(
        headers,
        [
            "week",
            "receipts",
            "disbursements",
            "facility_draws",
            "facility_repayments",
            "net_cash",
            "ending_cash",
            "drawn_balance",
            "available_facility",
            "headroom",
        ]
    );
    // Week 2: cash 300, draw 200, drawn 350, available 150, headroom 450.
    // Week 3: cash 220, repay 80, drawn 270, available 230, headroom 450.
    for (row, col, want) in [
        (2, 3, 200.0),
        (2, 6, 300.0),
        (2, 7, 350.0),
        (2, 8, 150.0),
        (2, 9, 450.0),
        (3, 4, 80.0),
        (3, 6, 220.0),
        (3, 7, 270.0),
        (3, 8, 230.0),
        (3, 9, 450.0),
    ] {
        assert_eq!(
            forecast.get((row, col)),
            Some(&Data::Float(want)),
            "({row},{col})"
        );
    }
}

#[test]
fn debt_reforecast_and_non_finite_projection_are_refused() {
    let reforecast_yaml = "forecast:\n  opening_cash: 100\n  weeks: 2\n  window_start: 2026-11-02\n  facility_limit: 500\n  opening_drawn: 50\nactuals_by_week:\n  2026-11-02: {receipts: 0, disbursements: 0, ending_cash: 100}\npredicted: []\ninvoices: []\nreceipts: []\nopen_invoices: []\n";
    assert!(
        au_fpa_pack::reforecast_from_actuals(reforecast_yaml)
            .unwrap_err()
            .contains("opening_drawn, facility_draws or facility_repayments")
    );
    let rate_reforecast_yaml = "forecast:\n  opening_cash: 100\n  weeks: 2\n  window_start: 2026-11-02\n  facility_limit: 500\n  facility_rate: 0.052\nactuals_by_week:\n  2026-11-02: {receipts: 0, disbursements: 0, ending_cash: 100}\npredicted: []\ninvoices: []\nreceipts: []\nopen_invoices: []\n";
    assert!(
        au_fpa_pack::reforecast_from_actuals(rate_reforecast_yaml)
            .unwrap_err()
            .contains("facility_rate")
    );
    let folder = tempfile::tempdir().unwrap();
    let cfg_path = folder.path().join("rate.yaml");
    let out_path = folder.path().join("rate.xlsx");
    fs::write(
        &cfg_path,
        "opening_cash: 100\nweeks: 2\nfacility_limit: 500\nopening_drawn: 200\nfacility_rate: 0.052\n",
    )
    .unwrap();
    let out = run(&[
        "cash13-workbook",
        cfg_path.to_str().unwrap(),
        out_path.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    let mut wb: Xlsx<_> = open_workbook(&out_path).unwrap();
    let sheet = wb.worksheet_range("Forecast").unwrap();
    assert_eq!(
        sheet.get((0, 5)),
        Some(&Data::String("facility_interest".into()))
    );
    assert_eq!(sheet.get((1, 5)), Some(&Data::Float(0.2)));
    let overflow = "opening_cash: 1e308\nweeks: 1\nfacility_limit: 1e308\nopening_drawn: 0\nfacility_draws: [{name: Overflow, amount: 1e308, start_week: 1}]\n";
    assert!(
        au_fpa_pack::cash13(overflow, None)
            .unwrap_err()
            .contains("non-finite projection in week 1")
    );
}

#[test]
fn cash13_workbook_cli_preserves_inputs_and_prior_output_when_refusing() {
    let folder = tempfile::tempdir().unwrap();
    let config = folder.path().join("inputs.yaml");
    let scenario = folder.path().join("scenario.yaml");
    let out = folder.path().join("runway.xlsx");
    fs::write(&config, CONFIG).unwrap();
    fs::write(&scenario, SCENARIOS).unwrap();
    let config_arg = config.to_str().unwrap();
    let scenario_arg = scenario.to_str().unwrap();
    let output_arg = out.to_str().unwrap();
    let alias = folder.path().join("alias.xlsx");

    for (source, tail, diagnostic) in [
        (&config, &[][..], "must not overwrite the configuration"),
        (
            &scenario,
            &["--scenarios", scenario_arg][..],
            "must not overwrite the scenarios file",
        ),
    ] {
        let original = fs::read(source).unwrap();
        fs::hard_link(source, &alias).unwrap();
        let mut args = vec!["cash13-workbook", config_arg, alias.to_str().unwrap()];
        args.extend_from_slice(tail);
        let output = run(&args);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(str::from_utf8(&output.stderr).unwrap().contains(diagnostic));
        assert_eq!(fs::read(source).unwrap(), original);
        assert_eq!(fs::read(&alias).unwrap(), original);
        fs::remove_file(&alias).unwrap();
    }

    let output = run(&["cash13-workbook", config_arg, output_arg]);
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(receipt.get("scenarios").is_none());
    let workbook: Xlsx<_> = open_workbook(&out).unwrap();
    assert_eq!(workbook.sheet_names(), ["Forecast"]);
    let before = fs::read(&out).unwrap();
    fs::write(&scenario, "scenarios: [").unwrap();
    let output = run(&[
        "cash13-workbook",
        config_arg,
        output_arg,
        "--overwrite",
        "--scenarios",
        scenario_arg,
    ]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty() && !output.stderr.is_empty());
    assert_eq!(fs::read(&out).unwrap(), before);
    assert_eq!(fs::read_to_string(&config).unwrap(), CONFIG);
}

#[test]
fn workbook_commands_keep_an_existing_file_unless_told_to_replace_it() {
    let folder = tempfile::tempdir().unwrap();
    let config = folder.path().join("inputs.yaml");
    let out = folder.path().join("Client FS.xlsx");
    fs::write(&config, CONFIG).unwrap();
    for (command, source, sheet) in [
        ("cash13-workbook", config.to_str().unwrap(), "Forecast"),
        ("model-export", "rust/model.yaml", "Model"),
    ] {
        let arguments = [command, source, out.to_str().unwrap()];
        let saved = |output: std::process::Output| {
            assert!(output.status.success(), "{output:?}");
            let workbook: Xlsx<_> = open_workbook(&out).unwrap();
            assert!(workbook.sheet_names().iter().any(|name| name == sheet));
        };
        saved(run(&arguments));

        fs::write(&out, b"an unrelated workbook").unwrap();
        let refused = run(&arguments);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr)
                .contains("Client FS.xlsx already exists; pass --overwrite to replace it"),
            "{refused:?}"
        );
        assert_eq!(fs::read(&out).unwrap(), b"an unrelated workbook");

        saved(run(&[&arguments[..], &["--overwrite"]].concat()));
        fs::remove_file(&out).unwrap();
    }
    let unknown = run(&["model-export", "rust/model.yaml", "new.xlsx", "--force"]);
    assert_eq!(unknown.status.code(), Some(2), "{unknown:?}");
}

#[test]
fn notes_reach_the_command_output_and_the_workbook() {
    let folder = tempfile::tempdir().unwrap();
    let config = folder.path().join("inputs.yaml");
    let out = folder.path().join("forecast.xlsx");
    let note = "=Super treated as paid before opening";
    fs::write(&config, format!("opening_cash: 100\nnotes: ['{note}']\n")).unwrap();
    let saved = run(&[
        "cash13-workbook",
        config.to_str().unwrap(),
        out.to_str().unwrap(),
    ]);
    assert!(saved.status.success(), "{saved:?}");
    let reply: serde_json::Value = serde_json::from_slice(&saved.stdout).unwrap();
    assert_eq!(reply["notes"], serde_json::json!([note]));
    let mut workbook: Xlsx<_> = open_workbook(&out).unwrap();
    let sheet = workbook.worksheet_range("Notes").unwrap();
    assert_eq!(sheet.get_value((1, 0)).unwrap().to_string(), note);
}

#[test]
fn costs_that_are_not_derived_reach_the_workbook() {
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str| folder.path().join(name).to_str().unwrap().to_owned();
    fs::write(file("balance.csv"), "Code,Account,Amount\n090,Bank,5000\n").unwrap();
    let derived = run(&[
        "cash13-from-export",
        "--balance-sheet",
        &file("balance.csv"),
        "--balance-sheet-date",
        "2026-09-30",
        "--bank-account",
        "090",
        "--window-start",
        "2026-10-01",
        "--out",
        &file("cash.yaml"),
    ]);
    assert!(derived.status.success(), "{derived:?}");
    let saved = run(&["cash13-workbook", &file("cash.yaml"), &file("cash.xlsx")]);
    assert!(saved.status.success(), "{saved:?}");
    let mut workbook: Xlsx<_> = open_workbook(file("cash.xlsx")).unwrap();
    let sheet = workbook.worksheet_range("Notes").unwrap();
    assert_eq!(
        sheet.get_value((1, 0)).unwrap().to_string(),
        "When derived from exports as at 2026-09-30: Payroll, super guarantee and other recurring costs are not \
         derived: these exports do not date them, so add \
         them to the config before relying on the forecast."
    );
}

#[test]
fn aged_tie_out_cli_flags_reach_the_workbook_and_reject_blank_names() {
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str| folder.path().join(name).to_str().unwrap().to_owned();
    fs::write(
        file("balance.csv"),
        "Code,Account,Amount\n090,Bank,5000\n610,Debtors,1000\n800,Creditors,-450\n",
    )
    .unwrap();
    fs::write(
        file("ar.csv"),
        "Customer,Invoice,Due Date,Due\nA,1,2026-10-05,1250\n",
    )
    .unwrap();
    fs::write(
        file("ap.csv"),
        "Supplier,Bill,Due Date,Due\nC,3,2026-10-05,450\n",
    )
    .unwrap();
    let derived = run(&[
        "cash13-from-export",
        "--balance-sheet",
        &file("balance.csv"),
        "--balance-sheet-date",
        "2026-09-30",
        "--bank-account",
        "090",
        "--window-start",
        "2026-10-01",
        "--receivables",
        &file("ar.csv"),
        "--receivables-account",
        "610",
        "--payables",
        &file("ap.csv"),
        "--payables-account",
        "800",
        "--out",
        &file("cash.yaml"),
    ]);
    assert!(derived.status.success(), "{derived:?}");
    let gap = "The aged receivables total 1250.00, but the balance of 610 as at 2026-09-30 is 1000.00. \
               The listing is 250.00 higher: find the difference before relying on the forecast.";
    let saved = run(&["cash13-workbook", &file("cash.yaml"), &file("cash.xlsx")]);
    assert!(saved.status.success(), "{saved:?}");
    let mut workbook: Xlsx<_> = open_workbook(file("cash.xlsx")).unwrap();
    let sheet = workbook.worksheet_range("Notes").unwrap();
    assert_eq!(sheet.get_value((1, 0)).unwrap().to_string(), gap);
    let reply: serde_json::Value = serde_json::from_slice(&derived.stdout).unwrap();
    let assumptions = reply["data"]["assumptions"].as_array().unwrap();
    assert!(assumptions.iter().any(|entry| {
        entry == "The aged payables total 450.00, which agrees with the balance of 800 as at 2026-09-30."
    }));

    let bad = run(&[
        "cash13-from-export",
        "--balance-sheet",
        &file("balance.csv"),
        "--balance-sheet-date",
        "2026-09-30",
        "--bank-account",
        "090",
        "--window-start",
        "2026-10-01",
        "--receivables",
        &file("ar.csv"),
        "--receivables-account",
        "",
        "--out",
        &file("bad.yaml"),
    ]);
    assert!(!bad.status.success());
    let stderr = String::from_utf8_lossy(&bad.stdout);
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(
        format!("{stderr}{err}").contains("receivables_accounts cannot contain an empty or blank"),
        "stdout={stderr} stderr={err}"
    );
}

#[test]
fn liquidity_floor_and_automatic_draws_reach_the_receipt_and_both_sheets() {
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str| folder.path().join(name).to_str().unwrap().to_owned();
    // Rent of 150 a week draws 50 in week 1 and the last 100 in week 2, so headroom runs 150, 0, -150.
    fs::write(
        file("inputs.yaml"),
        "opening_cash: 200\nweeks: 3\nfacility_limit: 100\nmin_cash: 100\nauto_draw: true\nmin_liquidity: 100\n\
         disbursements: [{name: Rent, start_week: 1, amount: 150, recurrence: weekly}]\n",
    )
    .unwrap();
    fs::write(
        file("scenarios.yaml"),
        "scenarios: [{name: Funded, opening_cash: 5000}]\n",
    )
    .unwrap();
    let output = run(&[
        "cash13-workbook",
        &file("inputs.yaml"),
        &file("cash.xlsx"),
        "--scenarios",
        &file("scenarios.yaml"),
    ]);
    assert!(output.status.success(), "{output:?}");
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["runway"]["first_min_liquidity_breach_week"], 2);
    assert_eq!(
        receipt["runway"]["min_liquidity_breach_weeks"],
        serde_json::json!([2, 3])
    );

    let mut workbook: Xlsx<_> = open_workbook(file("cash.xlsx")).unwrap();
    let forecast = workbook.worksheet_range("Forecast").unwrap();
    let text = |value: &str| Data::String(value.into());
    let rows: Vec<_> = forecast.rows().collect();
    assert_eq!(
        rows[0][5..=6],
        [text("auto_draws"), text("auto_repayments")]
    );
    assert_eq!(rows[0][12], text("min_liquidity_breach"));
    assert_eq!(rows[1][5..=6], [Data::Float(50.0), Data::Float(0.0)]);
    let floor: Vec<_> = rows[1..].iter().map(|row| &row[12]).collect();
    assert_eq!(
        floor,
        [&Data::Bool(false), &Data::Bool(true), &Data::Bool(true)]
    );
    let formulas = workbook.worksheet_formula("Forecast").unwrap();
    let formula = |column| formulas.get_value((2, column)).map(String::as_str);
    assert_eq!(formula(8), Some("I2+H3"));
    assert_eq!(formula(12), Some("ROUND(L3,2)<ROUND(100,2)"));
    let scenarios = workbook.worksheet_range("Scenarios").unwrap();
    let rows: Vec<_> = scenarios.rows().collect();
    assert_eq!(
        rows[0][8..],
        [
            text("first_min_liquidity_breach_week"),
            text("min_liquidity_breach_weeks"),
            text("ending_cash"),
        ]
    );
    assert_eq!(rows[1][8..=9], [Data::Float(2.0), text("2, 3")]);
    assert_eq!(rows[2][8..=9], [Data::Empty, Data::Empty]);
}
