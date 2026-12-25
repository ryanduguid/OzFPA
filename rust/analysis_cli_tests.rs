use super::run;

#[test]
fn monthly_exports_distinguish_real_dates_around_excels_fictitious_leap_day() {
    use calamine::{Data, Reader, Xlsx, open_workbook};
    use jiff::civil::Date;

    let folder = tempfile::tempdir().unwrap();
    let target = folder.path().join("dated.xlsx");
    let export = |year, month, day| {
        let date = Date::new(year, month, day).unwrap();
        au_fpa_pack::model_to_excel(include_str!("model.yaml"), &target, Some(date))
    };
    for (month, day, serial) in [(2, 28, 59.0), (3, 1, 61.0)] {
        export(1900, month, day).unwrap();
        let mut book: Xlsx<_> = open_workbook(&target).unwrap();
        let sheet = book.worksheet_range("Assumptions").unwrap();
        let Some(Data::DateTime(date)) = sheet.get_value((0, 3)) else {
            panic!("missing input date in Assumptions!D1");
        };
        assert_eq!(date.as_f64(), serial);
    }
    let saved = std::fs::read(&target).unwrap();
    // jiff::civil::Date represents years -9999..=9999; year 10000 cannot be constructed.
    let error = export(0, 1, 1).unwrap_err();
    assert!(error.contains("input date is out of range"), "{error}");
    assert_eq!(std::fs::read(&target).unwrap(), saved);
    assert!(Date::new(10_000, 1, 1).is_err());
}

#[test]
fn monthly_commands_compare_inputs_and_export_without_debt() {
    let folder = tempfile::tempdir().unwrap();
    let source = folder.path().join("company.yaml");
    let path = folder.path().join("forecast.xlsx");
    let mut config: serde_json::Value = yaml_serde::from_str(include_str!("model.yaml")).unwrap();
    config["debt"] = serde_json::json!([]);
    let input = config.to_string();
    std::fs::write(&source, &input).unwrap();
    let file = source.to_str().unwrap();
    let compare = |other| run(&["model-assumptions", file, "--previous", other]);
    let valid = compare("rust/model.yaml");
    assert!(valid.status.success(), "{valid:?}");
    let report: serde_json::Value = serde_json::from_slice(&valid.stdout).unwrap();
    let expected =
        au_fpa_pack::model_assumptions(&input, Some(include_str!("model.yaml"))).unwrap();
    assert_eq!(report, serde_json::to_value(expected).unwrap());
    let invalid = compare("rust/example.yaml");
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("previous configuration:"));
    let export = run(&["model-export", file, path.to_str().unwrap()]);
    assert!(export.status.success(), "{export:?}");
    assert!(au_fpa_pack::verify_structure(&path).unwrap().passed);
    assert_eq!(std::fs::read_to_string(source).unwrap(), input);
}

#[test]
fn figure_ties_distinguishes_mismatches_from_usage_errors() {
    let missing = run(&["figure-ties"]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(missing.stdout.is_empty());
    let matched = run(&["figure-ties", "rust/figure-ties.json"]);
    assert!(matched.status.success());
    assert_eq!(String::from_utf8(matched.stdout).unwrap().trim(), "[]");
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("different.json");
    let changed = include_str!("figure-ties.json").replace("12 visits", "13 visits");
    std::fs::write(&file, changed).unwrap();
    let result = run(&["figure-ties", file.to_str().unwrap()]);
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stderr.is_empty());
    let problems: Vec<String> = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(problems, ["Visits and cash: text 13, source 12"]);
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

#[test]
fn monthly_export_dates_its_inputs_in_the_zone_that_tz_names() {
    use std::time::{Duration, SystemTime};

    let folder = tempfile::tempdir().unwrap();
    let config = folder.path().join("model.yaml");
    std::fs::write(&config, include_str!("model.yaml")).unwrap();
    // Seconds from 1970-01-01T00:00:00Z, the zone and the date there.
    for (index, (seconds, zone, expected)) in [
        (-1_i64, "UTC", "1969-12-31"),
        (0, "UTC", "1970-01-01"),
        // 2026-07-01T14:00:00Z
        (1_782_914_400, "UTC", "2026-07-01"),
        (1_782_914_400, "Australia/Sydney", "2026-07-02"),
        // An empty or unknown zone means UTC.
        (1_782_914_400, "", "2026-07-01"),
        (1_782_914_400, "Nonsense/Zone", "2026-07-01"),
        // 2026-07-01T03:00:00Z
        (1_782_874_800, "America/New_York", "2026-06-30"),
        // 1979-03-04T13:30:00Z: daylight saving had ended that morning.
        (289_402_200, "Australia/Sydney", "1979-03-04"),
        // 2000-09-24T13:30:00Z: daylight saving began in August for the Olympics.
        (969_802_200, "Australia/Sydney", "2000-09-25"),
    ]
    .into_iter()
    .enumerate()
    {
        let distance = Duration::from_secs(seconds.unsigned_abs());
        let modified = if seconds < 0 {
            SystemTime::UNIX_EPOCH - distance
        } else {
            SystemTime::UNIX_EPOCH + distance
        };
        std::fs::File::options()
            .write(true)
            .open(&config)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
            .arg("model-export")
            .arg(&config)
            .arg(folder.path().join(format!("{index}.xlsx")))
            .env("TZ", zone)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let receipt: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(receipt["inputs_updated"], expected, "{seconds} {zone}");
    }
}

#[test]
fn exported_fixed_costs_escalate_every_12_months() {
    use calamine::{Data, Reader, Xlsx, open_workbook};

    let folder = tempfile::tempdir().unwrap();
    let target = folder.path().join("model.xlsx");
    let config = include_str!("model.yaml")
        .replace("horizon_months: 3", "horizon_months: 25")
        .replace(
            "monthly_amount: 300}",
            "monthly_amount: 300, escalation_rate: 0.04}",
        )
        .replace("monthly_principal: 100", "monthly_principal: 1");
    au_fpa_pack::model_to_excel(&config, &target, None).unwrap();
    assert!(au_fpa_pack::verify_structure(&target).unwrap().passed);

    let mut book: Xlsx<_> = open_workbook(&target).unwrap();
    let inputs = book.worksheet_range("Assumptions").unwrap();
    let rate = inputs
        .rows()
        .find(|row| row[0] == Data::String("opex_escalation_1".into()))
        .unwrap();
    assert_eq!(rate[1], Data::Float(0.04));
    let model = book.worksheet_formula("Model").unwrap();
    let cells: Vec<_> = model
        .cells()
        .filter(|(_, _, formula)| formula.starts_with("opex_amount_1"))
        .map(|(_, _, formula)| formula.as_str())
        .collect();
    assert_eq!(cells.len(), 25);
    for (month, year) in [(0, 0), (11, 0), (12, 1), (23, 1), (24, 2)] {
        assert_eq!(
            cells[month],
            format!("opex_amount_1*(1+opex_escalation_1)^{year}")
        );
    }
}
