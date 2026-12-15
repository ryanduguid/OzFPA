use std::ffi::OsString;

use indexmap::IndexMap;
use serde_json::value::RawValue;

use crate::{
    CompanyWorkspace, EpochEvidence, EpochStatus, FigureTie, MetricDirection, MetricObjective,
    ResearchObjective, Segment, Sku, depreciation, depreciation_amount::Decimal, depreciation_json,
    divest, evaluate_challenger, figure_problems, load_depreciation_evidence, model_assumptions,
    net_debt_to_ebitda, python_text, research, roll_up_segments, sku_profitability, snapshot,
    workbook,
};

pub(crate) fn non_utf8_os(suffix: &str) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let mut bytes = vec![0xff];
        bytes.extend_from_slice(suffix.as_bytes());
        OsString::from_vec(bytes)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let mut wide = vec![0xD800u16];
        wide.extend(suffix.encode_utf16());
        OsString::from_wide(&wide)
    }
}

#[test]
fn python_text_sku_segments_and_workbook_cover_edge_branches() {
    assert_eq!(python_text::iso_date("2026-01-1"), None);

    let non_finite_margin = Sku {
        name: "Tiny".into(),
        units: 1.0,
        price: 1e-308,
        unit_cost: 1e308,
    };
    assert!(sku_profitability(&[non_finite_margin]).is_err());

    let overflow_seg = [
        Segment {
            name: "A".into(),
            net_sales: f64::MAX,
            growth_rate: 0.0,
            ebitda_margin: 0.1,
        },
        Segment {
            name: "B".into(),
            net_sales: f64::MAX,
            growth_rate: 0.0,
            ebitda_margin: 0.1,
        },
    ];
    assert!(roll_up_segments(&overflow_seg).is_err());
    let zero_seg = [Segment {
        name: "Z".into(),
        net_sales: 0.0,
        growth_rate: 0.0,
        ebitda_margin: 0.0,
    }];
    assert_eq!(roll_up_segments(&zero_seg).unwrap().ebitda_margin, 0.0);

    let base = include_str!("model.yaml");
    let with_tax = format!("{base}\nincome_tax:\n  payments:\n    '2026-07': 100\n");
    assert!(workbook::build(&with_tax, None).is_err());
    let no_opex = base.replace(
        "opex:\n  - {name: Rent, kind: fixed, monthly_amount: 300}\n  - {name: Fees, kind: variable, pct_of_revenue: 0.1}\n",
        "opex: []\n",
    );
    let _ = workbook::build(&no_opex, None).unwrap();
}

#[test]
fn assumptions_covers_income_tax_payments_and_added_rows() {
    let base = include_str!("model.yaml");
    let with_tax = format!("{base}\nincome_tax:\n  payments:\n    '2026-07': 100\n");
    let report = model_assumptions(&with_tax, Some(base)).unwrap();
    assert_eq!(
        report.methods["income_tax"],
        "Income-year provision with explicit cash payments"
    );
    assert!(
        report
            .assumptions
            .iter()
            .any(|row| row.path == "/income_tax/payments/2026-07" && row.change == "added")
    );
}

#[test]
fn figures_covers_negative_currency_and_string_or_bool_sources() {
    let raw_neg = RawValue::from_string("-12.50".into()).unwrap();
    let raw_str = RawValue::from_string("\"hello\"".into()).unwrap();
    let raw_bool = RawValue::from_string("true".into()).unwrap();
    let ties = vec![
        FigureTie {
            name: "neg".into(),
            pattern: r"(\(\$12\.50\))".into(),
            sources: vec![&raw_neg],
        },
        FigureTie {
            name: "str".into(),
            pattern: r"(hello)".into(),
            sources: vec![&raw_str],
        },
        FigureTie {
            name: "bool".into(),
            pattern: r"(100)".into(),
            sources: vec![&raw_bool],
        },
    ];
    let problems = figure_problems("($12.50) hello 100", &ties).unwrap();
    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("bool"));
}

#[test]
fn depreciation_amount_and_json_cover_remaining_edges() {
    assert!(Decimal::parse("10e999999999999999999").is_err());
    let zero_scaled = Decimal::parse("0.000").unwrap();
    let one = Decimal::parse("1").unwrap();
    let ten = Decimal::parse("10").unwrap();
    assert_eq!(zero_scaled.add(&one).unwrap().0.to_string(), "1.000");
    assert_eq!(one.add(&ten).unwrap().0.to_string(), "11");
    assert!(
        Decimal::parse("99999999999999999999999999.999")
            .unwrap()
            .cents()
            .is_err()
    );
    let carried = Decimal::parse("9999999999999999999999999999")
        .unwrap()
        .add(&Decimal::parse("0.6").unwrap())
        .unwrap();
    assert!(carried.1);

    let inf = RawValue::from_string("1e9999".into()).unwrap();
    assert_eq!(depreciation_json::describe(Some(&inf), false), "inf");
    let deep = RawValue::from_string("[".repeat(1002) + &"]".repeat(1002)).unwrap();
    assert!(depreciation_json::describe(Some(&deep), false).starts_with('['));

    let t = RawValue::from_string("true".into()).unwrap();
    let f = RawValue::from_string("0.0".into()).unwrap();
    let nz = RawValue::from_string("1.5".into()).unwrap();
    let arr = RawValue::from_string("[1]".into()).unwrap();
    let empty_arr = RawValue::from_string("[ ]".into()).unwrap();
    assert!(depreciation_json::truthy(Some(&t)));
    assert!(!depreciation_json::truthy(Some(&f)));
    assert!(depreciation_json::truthy(Some(&nz)));
    assert!(depreciation_json::truthy(Some(&arr)));
    assert!(!depreciation_json::truthy(Some(&empty_arr)));

    assert!(depreciation_json::legacy_constants(r#"{"a":Infinity,"b":NaNx}"#).contains("1e9999"));
    assert!(depreciation_json::forecast_float(&f64::NAN, serde_json::value::Serializer).is_err());
}

fn signed_evidence(calc_json: &str) -> String {
    let raw = RawValue::from_string(calc_json.into()).unwrap();
    let digest = depreciation_json::digest(&raw).unwrap();
    format!(
        r#"{{"schema":"calculation-evidence/1","calculation_sha256":"{digest}","calculation":{calc_json}}}"#
    )
}

fn sample_calc(disclaimer: &str, synthetic: &str, up_open: &str, norm_open: &str) -> String {
    format!(
        r#"{{
            "schema":"calculation-evidence/1","label":"Test",
            "call":{{"status":"COMPUTED"}},"synthetic_input":{synthetic},
            "validation":{{"accepted":true,"findings":[]}},
            "normalised":{{"values":{{"opening_wdv":{norm_open},"closing_wdv":"90.00","range_dep":"10.00"}}}},
            "upstream":{{
                "response":{{"opening_wdv":{up_open},"cost_additions":null,"closing_wdv":"90.00","range_dep":"10.00"}},
                "advisory":{{"notes":[],"disclaimer":{disclaimer}}}
            }}
        }}"#
    )
}

#[test]
fn depreciation_evidence_and_schedule_cover_advisory_and_nan() {
    let dir = tempfile::tempdir().unwrap();
    let arr = dir.path().join("arr.json");
    std::fs::write(&arr, "[]").unwrap();
    assert!(load_depreciation_evidence(&arr).is_err());

    let ok_path = dir.path().join("ok.json");
    std::fs::write(
        &ok_path,
        signed_evidence(&sample_calc(r#""  note  ""#, "false", "null", "null")),
    )
    .unwrap();
    let ev = load_depreciation_evidence(&ok_path).unwrap();
    assert!(
        serde_json::to_value(&ev).unwrap()["advisory_notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n == "note")
    );
    let bad = depreciation::depreciation_schedule(
        &ev,
        "months: ['2026-07']\npurchases:\n  - {month: '2026-07', amount: .nan}\n",
    );
    assert!(bad.unwrap_err().contains("must be finite"));
}

#[test]
fn depreciation_evidence_covers_empty_disclaimer_and_validation_errors() {
    let dir = tempfile::tempdir().unwrap();
    let empty_disc = dir.path().join("empty_disc.json");
    std::fs::write(
        &empty_disc,
        signed_evidence(&sample_calc(r#""   ""#, "false", "null", "null")),
    )
    .unwrap();
    assert!(load_depreciation_evidence(&empty_disc).is_ok());

    for (name, calc) in [
        ("bad_disc.json", sample_calc("123", "false", "null", "null")),
        (
            "bad_syn.json",
            sample_calc("null", r#""yes""#, "null", "null"),
        ),
        (
            "mismatch.json",
            sample_calc("null", "false", r#""100.00""#, "null"),
        ),
    ] {
        let p = dir.path().join(name);
        std::fs::write(&p, signed_evidence(&calc)).unwrap();
        assert!(load_depreciation_evidence(&p).is_err(), "{name}");
    }
}

#[test]
fn divestiture_covers_empty_underflow_missing_columns_and_duplicates() {
    let empty_lev = r#"{"forecast":{"monthly_index":true,"index":[],"columns":["ebitda"],"rows":[]},"debt_balance":10,"cash":0}"#;
    assert_eq!(net_debt_to_ebitda(empty_lev).unwrap(), None);

    let underflow = r#"{"forecast":{"monthly_index":true,"index":["2026-07"],"columns":["ebitda"],"rows":[[1e200]]},"debt_balance":1e-200,"cash":0}"#;
    assert!(
        net_debt_to_ebitda(underflow)
            .unwrap_err()
            .contains("below the supported numeric range")
    );

    let non_finite_cell = r#"{"forecast":{"monthly_index":true,"index":["2026-07"],"columns":["revenue","gross_profit","opex","da","interest","capex","wc_cash_impact","principal","change_in_cash","ending_cash"],"rows":[[10,5,1,1,0,0,0,0,0,10]]},"sale_month":0,"carve_out":{"revenue":1,"gross_profit":1,"opex":0,"da":"bad"},"proceeds":0,"annual_rate":0,"tax_rate":0.3}"#;
    assert!(divest(non_finite_cell).is_err());

    // Missing optional CASH_COLUMNS (ebitda, etc.) exercises ensure_column:
    // sale_month=0 succeeds, sale_month=1 hits ForecastCell::Amount(NaN) in untouched row 0.
    let minimal = r#"{"forecast":{"monthly_index":true,"index":["2026-07","2026-08"],"columns":["revenue","gross_profit","opex","da","interest","capex","wc_cash_impact","principal","change_in_cash","ending_cash","bad_debts"],"rows":[[10,5,1,1,0,0,0,0,-5,-10,1],[10,5,1,1,0,0,0,0,-5,-15,1]]},"sale_month":0,"carve_out":{"revenue":1,"gross_profit":1,"opex":0},"proceeds":0,"annual_rate":0,"tax_rate":0.3}"#;
    let out = divest(minimal).unwrap();
    assert!(out.columns.iter().any(|c| c == "ebitda"));
    assert!(divest(&minimal.replace(r#""sale_month":0"#, r#""sale_month":1"#)).is_err());

    // sale_month == rows.len() skips apply_sale branch
    let no_sale = minimal.replace(r#""sale_month":0"#, r#""sale_month":2"#);
    assert!(divest(&no_sale).is_ok());

    // Duplicate index labels in sale periods
    let dup = minimal.replace(r#""2026-08""#, r#""2026-07""#);
    assert!(divest(&dup).unwrap_err().contains("duplicate labels"));

    // Missing required column
    let missing_col = minimal.replace(r#""principal","#, r#""other","#);
    assert!(
        divest(&missing_col)
            .unwrap_err()
            .contains("missing forecast")
    );

    // Non-finite tax_rate hits read_number line 45 (.finite().ok_or_else)
    let inf_tax = minimal.replace(r#""tax_rate":0.3"#, r#""tax_rate":1e999"#);
    assert!(divest(&inf_tax).is_err());

    // Non-finite bad_debts
    let bad_bd = minimal.replace("0,-5,-15,1]", "0,-5,-15,1e999]");
    assert!(divest(&bad_bd).is_err());
}

fn metric_objective(min_improvement: f64) -> ResearchObjective {
    ResearchObjective {
        metrics: vec![MetricObjective {
            name: "m".into(),
            direction: MetricDirection::Lower,
            weight: 1.0,
        }],
        hard_checks: vec![],
        min_improvement,
        complexity_penalty: 0.0,
        max_metric_regression: None,
    }
}

#[test]
fn research_objective_and_evidence_cover_validation_edges() {
    let empty_obj = ResearchObjective {
        metrics: vec![],
        hard_checks: vec![],
        min_improvement: 0.0,
        complexity_penalty: 0.0,
        max_metric_regression: None,
    };
    assert!(empty_obj.validate().is_err());
    assert!(metric_objective(f64::NAN).validate().is_err());

    let overflow_ev = EpochEvidence {
        champion_metrics: IndexMap::from([("m".into(), 1e-308)]),
        challenger_metrics: IndexMap::from([("m".into(), 1e308)]),
        champion_complexity: 0.0,
        challenger_complexity: 0.0,
        checks: vec![],
    };
    assert!(evaluate_challenger(&metric_objective(0.0), overflow_ev).is_err());
    assert!(
        yaml_serde::from_str::<EpochEvidence>(
            "champion_metrics:\n  m: bad\nchallenger_metrics: {}\nchecks: []\n"
        )
        .is_err()
    );
    assert!(research::check_epoch_id("BAD_ID!").is_err());
}

#[test]
fn research_epoch_record_rejects_nan_evaluation_and_accepts_generated() {
    let dir = tempfile::tempdir().unwrap();
    CompanyWorkspace::initialize(dir.path(), "Acme").unwrap();
    let ws = CompanyWorkspace::open(dir.path()).unwrap().unwrap();
    let mut epoch = crate::ResearchEpoch {
        schema_version: 1,
        epoch_id: "e-1".into(),
        created: "2026-07-01T00:00:00Z".into(),
        status: EpochStatus::Generated,
        hypothesis: "h".into(),
        champion_id: "c0".into(),
        challenger_id: "c1".into(),
        memory_sources: vec![],
        files_changed: vec![],
        training_periods: vec![],
        holdout_periods: vec![],
        checks: vec![],
        evaluation: Some(crate::EpochEvaluation {
            champion_metrics: IndexMap::new(),
            challenger_metrics: IndexMap::new(),
            per_metric_improvement: IndexMap::new(),
            weighted_improvement: f64::NAN,
            complexity_cost: 0.0,
            champion_complexity: None,
            challenger_complexity: None,
            objective_gain: 0.0,
            hard_checks_passed: true,
            regression_guard_passed: true,
            promotion_eligible: false,
        }),
        notes: String::new(),
    };
    assert!(ws.record_research_epoch(&epoch, false).is_err());
    epoch.evaluation = None;
    ws.record_research_epoch(&epoch, false).unwrap();
}

#[test]
fn snapshot_covers_missing_prediction_and_yaml_tag_edges() {
    let dir = tempfile::tempdir().unwrap();
    CompanyWorkspace::initialize(dir.path(), "Acme").unwrap();
    let ws = CompanyWorkspace::open(dir.path()).unwrap().unwrap();
    let snap_yaml = r#"{"label":"s1","created":"2026-06-30","score_lines":["revenue"],"assumptions":{"name":"On","start_month":"2026-07","horizon_months":1,"tax_rate":0.0,"da_monthly":0.0,"channels":[{"name":"S","annual_revenue":1200.0,"cogs_pct":0.5,"seasonality":[1,1,1,1,1,1,1,1,1,1,1,1]}],"opening_balances":{"cash":0.0},"working_capital":{"dso_days":0.0,"dpo_days":0.0,"dio_days":0.0}}}"#;
    ws.capture_snapshot("s1", snap_yaml, false).unwrap();
    let actuals = "actuals:\n  revenue: 10.0\n  ending_cash: 10.0\n  ebitda: 10.0\n  operating_cash_flow: 10.0\n  free_cash_flow: 10.0\n";
    assert!(
        ws.score_snapshot("s1", actuals, true)
            .unwrap_err()
            .contains("missing a prediction")
    );

    let empty_map = yaml_serde::Value::Mapping(yaml_serde::Mapping::new());
    assert_eq!(snapshot::snapshot_text(&empty_map).unwrap(), "{}\n");
    for tag in ["!custom", "!ozfpa-unknown"] {
        let tagged = yaml_serde::Value::Tagged(Box::new(yaml_serde::value::TaggedValue {
            tag: yaml_serde::value::Tag::new(tag),
            value: yaml_serde::Value::Null,
        }));
        assert!(snapshot::snapshot_text(&tagged).is_err());
    }
    assert!(snapshot::verify_preserved("1\n", &yaml_serde::Value::from(2)).is_err());
}
