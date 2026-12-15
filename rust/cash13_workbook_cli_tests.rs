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
        "--scenarios",
        scenario_arg,
    ]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty() && !output.stderr.is_empty());
    assert_eq!(fs::read(&out).unwrap(), before);
    assert_eq!(fs::read_to_string(&config).unwrap(), CONFIG);
}
