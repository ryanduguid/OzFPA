use std::path::Path;

use chrono::NaiveDate;
use serde_json::value::RawValue;

use crate::{
    Cash13ExportFiles, Cash13ExportOptions, Cash13TaxOptions, CompanyWorkspace, FigureTie,
    MappingRule, McpServer, Segment, Sku, SourceRecord, cash13_config_from_export_files,
    cash13_exports, depreciation, depreciation_amount::Decimal, depreciation_json,
    diagnose_workspace, divest, figure_problems, load_depreciation_evidence, load_model_registry,
    model_assumptions, net_debt_to_ebitda, python_text, receivables::Id, segment_pnl,
    segments_to_channels, sku_profitability, workbook, workspace_entrypoints::EntrypointRegistry,
    xero_budget, xero_report,
};

#[test]
fn python_text_covers_iso_dates_quotes_and_tiny_floats() {
    assert_eq!(
        python_text::iso_date("2026-W01-1"),
        NaiveDate::from_ymd_opt(2025, 12, 29)
    );
    assert_eq!(
        python_text::iso_date("2026-W01"),
        NaiveDate::from_ymd_opt(2025, 12, 29)
    );
    assert_eq!(
        python_text::iso_date("2026W01"),
        NaiveDate::from_ymd_opt(2025, 12, 29)
    );
    assert_eq!(
        python_text::iso_date("20260115"),
        NaiveDate::from_ymd_opt(2026, 1, 15)
    );
    assert_eq!(python_text::iso_date("not-a-date"), None);
    assert_eq!(python_text::iso_date("2026-01-15-extra"), None);
    assert_eq!(python_text::iso_date("2026-01-1\u{00e9}"), None);

    assert_eq!(python_text::quote("a'b"), "\"a'b\"");
    assert_eq!(
        python_text::quote("a\nb\rc\td'\"\\"),
        "'a\\nb\\rc\\td\\'\"\\\\'"
    );
    assert_eq!(python_text::float_text(1.5e-5), "1.5e-05");
    assert_eq!(python_text::float_text(-2e-5), "-2e-05");
}

#[test]
fn sku_and_segments_cover_edge_cases() {
    let bad_rev = Sku {
        name: "A".into(),
        units: f64::MAX,
        price: 2.0,
        unit_cost: 1.0,
    };
    assert!(sku_profitability(&[bad_rev]).is_err());
    let bad_cogs = Sku {
        name: "A".into(),
        units: f64::MAX,
        price: 1.0,
        unit_cost: 2.0,
    };
    assert!(sku_profitability(&[bad_cogs]).is_err());
    let zero = Sku {
        name: "Z".into(),
        units: 0.0,
        price: 10.0,
        unit_cost: 5.0,
    };
    let rows = sku_profitability(&[zero]).expect("zero sku");
    assert_eq!(rows[0].gross_margin, 0.0);

    let seg_zero = Segment {
        name: "Zero".into(),
        net_sales: 0.0,
        growth_rate: 0.0,
        ebitda_margin: 0.0,
    };
    let pnl = segment_pnl(&[seg_zero]).expect("zero segment");
    assert_eq!(pnl[0].profit.ebitda_margin, 0.0);

    let reserved = Segment {
        name: "total".into(),
        net_sales: 10.0,
        growth_rate: 0.0,
        ebitda_margin: 0.5,
    };
    assert!(segments_to_channels(&[reserved], 0.5).is_err());
}

#[test]
fn receivables_id_deserializes_negative_i64() {
    let id: Id = serde_json::from_str("-42").expect("negative integer id");
    assert_eq!(id, Id::Integer(-42));
}

#[test]
fn depreciation_amount_and_json_cover_edge_branches() {
    assert!(Decimal::parse("").is_err());
    assert!(Decimal::parse("1e").is_err());
    assert!(Decimal::parse("1e+").is_err());
    let big = Decimal::parse("1e50").expect("big decimal");
    assert!(big.cents().is_err());
    let small = Decimal::parse("1e-5").expect("small decimal");
    let sum = Decimal::parse("1000000000000000000000000000")
        .unwrap()
        .add(&small)
        .expect("add");
    assert!(sum.1);
    let _ = Decimal::parse("1e2").unwrap().to_string();

    let raw_bool = RawValue::from_string("true".into()).unwrap();
    let raw_float = RawValue::from_string("1.5".into()).unwrap();
    let raw_str = RawValue::from_string("\"  a  \"".into()).unwrap();
    assert_eq!(depreciation_json::describe(Some(&raw_bool), false), "True");
    assert_eq!(depreciation_json::describe(Some(&raw_float), false), "1.5");
    assert_eq!(depreciation_json::describe(Some(&raw_str), false), "  a  ");

    let escaped = r#"{"a":"\"NaN\"","b":NaN,"c":"Infinity"}"#;
    let conv = depreciation_json::legacy_constants(escaped);
    assert!(conv.contains("1e9999"));
    assert_eq!(
        depreciation_json::legacy_constants(r#"{"a":"NaN"}"#).as_ref(),
        r#"{"a":"NaN"}"#
    );

    let deep = "[".repeat(1002) + &"]".repeat(1002);
    let raw_deep = RawValue::from_string(deep).unwrap();
    assert!(depreciation_json::digest(&raw_deep).is_err());
}

#[test]
fn depreciation_evidence_and_schedule_cover_error_branches() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.json");
    assert!(load_depreciation_evidence(&missing).is_err());

    let bad_json = dir.path().join("bad.json");
    std::fs::write(&bad_json, "{not json").unwrap();
    assert!(load_depreciation_evidence(&bad_json).is_err());

    let bad_schema = dir.path().join("schema.json");
    std::fs::write(&bad_schema, r#"{"schema":"other/1","calculation":{}}"#).unwrap();
    assert!(load_depreciation_evidence(&bad_schema).is_err());

    let no_calc = dir.path().join("nocalc.json");
    std::fs::write(&no_calc, r#"{"schema":"calculation-evidence/1"}"#).unwrap();
    assert!(load_depreciation_evidence(&no_calc).is_err());

    let valid_fixture = Path::new("pyfpa/au/fixtures/depreciation-evidence-2025-26.json");
    if valid_fixture.exists() {
        let ev = load_depreciation_evidence(valid_fixture).expect("valid fixture");
        let err = depreciation::depreciation_schedule(
            &ev,
            "months: ['2026-07']\npurchases:\n  - month: '2026-07'\n    amount: .nan\n",
        );
        assert!(err.is_err());
    }
}

#[test]
fn figures_covers_regex_classes_and_mismatched_sources() {
    let raw = RawValue::from_string("-12.50".into()).unwrap();
    let ties = vec![
        FigureTie {
            name: "neg".into(),
            pattern: r"\s\S\W(-12\.50)".into(),
            sources: vec![&raw],
        },
        FigureTie {
            name: "mismatch".into(),
            pattern: r"(-12\.50)".into(),
            sources: vec![],
        },
    ];
    let problems = figure_problems(" x!-12.50", &ties).expect("figure check");
    assert!(
        problems
            .iter()
            .any(|p| p.contains("mismatch: 1 figures, 0 sources"))
    );

    let bad = vec![FigureTie {
        name: "bad".into(),
        pattern: "[unclosed".into(),
        sources: vec![],
    }];
    assert!(figure_problems("1", &bad).is_err());
}

#[test]
fn divestiture_covers_tax_paid_and_leverage_edges() {
    let with_tax_paid = r#"{
        "forecast": {"monthly_index": true, "index": ["2026-07"], "columns": ["tax_paid"], "rows": [[0.0]]},
        "sale_month": 0, "carve_out": {"revenue": 0, "gross_profit": 0, "opex": 0, "da": 0, "capex": 0},
        "proceeds": 0, "annual_rate": 0, "tax_rate": 0.3
    }"#;
    assert!(divest(with_tax_paid).is_err());

    let lev = |ebitda: &str, debt: &str, cash: &str| {
        format!(
            r#"{{"forecast":{{"monthly_index":true,"index":["2026-07"],"columns":["ebitda"],"rows":[[{ebitda}]]}},"debt_balance":{debt},"cash":{cash}}}"#
        )
    };
    assert_eq!(net_debt_to_ebitda(&lev("0", "0", "0")).unwrap(), None);
    assert!(
        net_debt_to_ebitda(&lev("-5", "100", "0"))
            .unwrap()
            .is_some()
    );
    assert!(net_debt_to_ebitda(&lev("1e-308", "1e308", "0")).is_err());
    assert!(net_debt_to_ebitda(&lev("1e308", "1e-308", "0")).is_err());
}

#[test]
fn cash13_exports_covers_labels_and_validation() {
    let encoded = cash13_exports::yaml_label("a\u{a0}b\u{2029}c\u{7f}d\u{1f600}");
    assert!(encoded.contains("\\_"));
    assert!(encoded.contains("\\P"));
    assert!(encoded.contains("\\x7F"));
    assert!(encoded.contains("\\U0001F600"));

    let dir = tempfile::tempdir().unwrap();
    let bs = dir.path().join("bs.csv");
    std::fs::write(&bs, "Code,Account,Amount\n100,Bank,1000\n200,Bank,500\n").unwrap();
    let opts = Cash13ExportOptions {
        balance_sheet: &bs,
        balance_sheet_date: NaiveDate::from_ymd_opt(2026, 6, 30),
        bank_accounts: &[],
        window_start: NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
        receivables: None,
        payables: None,
        bas_accounts: &[],
        weeks: 13,
    };
    assert!(
        cash13_config_from_export_files(
            opts,
            &Cash13TaxOptions::default(),
            &Cash13ExportFiles::default()
        )
        .is_err()
    );

    let opts_weeks = Cash13ExportOptions {
        balance_sheet: &bs,
        balance_sheet_date: NaiveDate::from_ymd_opt(2026, 6, 30),
        bank_accounts: &["100"],
        window_start: NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
        receivables: None,
        payables: None,
        bas_accounts: &[],
        weeks: 0,
    };
    assert!(
        cash13_config_from_export_files(
            opts_weeks,
            &Cash13TaxOptions::default(),
            &Cash13ExportFiles::default()
        )
        .is_err()
    );

    let opts_ambig = Cash13ExportOptions {
        balance_sheet: &bs,
        balance_sheet_date: NaiveDate::from_ymd_opt(2026, 6, 30),
        bank_accounts: &["Bank"],
        window_start: NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
        receivables: None,
        payables: None,
        bas_accounts: &[],
        weeks: 13,
    };
    assert!(
        cash13_config_from_export_files(
            opts_ambig,
            &Cash13TaxOptions::default(),
            &Cash13ExportFiles::default()
        )
        .is_err()
    );

    let opts_hist = Cash13ExportOptions {
        balance_sheet: &bs,
        balance_sheet_date: NaiveDate::from_ymd_opt(2026, 6, 30),
        bank_accounts: &["100"],
        window_start: NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
        receivables: None,
        payables: None,
        bas_accounts: &[],
        weeks: 13,
    };
    let files = Cash13ExportFiles {
        paid_invoices: Some(bs.clone()),
        ..Default::default()
    };
    assert!(
        cash13_config_from_export_files(opts_hist, &Cash13TaxOptions::default(), &files).is_err()
    );
}

#[test]
fn workspace_and_registry_cover_validation_branches() {
    let dir = tempfile::tempdir().unwrap();
    let report = diagnose_workspace(dir.path());
    assert!(!report.healthy);

    let _ = EntrypointRegistry::default();
    let empty_reg =
        load_model_registry(&dir.path().join("missing.yaml")).expect("default registry");
    assert!(empty_reg.champion.is_none());

    let _ = CompanyWorkspace::initialize(dir.path(), "Acme").unwrap();
    let ws = CompanyWorkspace::open(dir.path()).unwrap().unwrap();
    let bad_rule = MappingRule {
        source_id: "unknown_src".into(),
        source_value: "Sales".into(),
        target: "revenue".into(),
        rationale: "test".into(),
        status: "mapped".into(),
    };
    assert!(ws.register_mapping(bad_rule, false).is_err());

    let mut src = SourceRecord {
        source_id: "s1".into(),
        kind: "bad_kind".into(),
        location: "a.csv".into(),
        entity: "Acme".into(),
        currency: "AUD".into(),
        extraction_method: "csv".into(),
        refreshed_at: "".into(),
        notes: "".into(),
        periods: vec![],
    };
    assert!(src.validate().is_err());
    src.kind = "local_file".into();
    src.currency = "AU".into();
    assert!(src.validate().is_err());
    src.currency = "AUD".into();
    src.periods = vec![" ".into()];
    assert!(src.validate().is_err());
}

#[test]
fn xero_and_mcp_and_excel_cover_error_branches() {
    let dir = tempfile::tempdir().unwrap();
    let bad_budget = dir.path().join("bad_budget.json");
    std::fs::write(&bad_budget, "123").unwrap();
    assert!(xero_budget::read_xero_budget_controls(&bad_budget).is_err());

    let mut report = xero_report::XeroReport::default();
    report.rows.push(xero_report::XeroRow {
        code: "".into(),
        account: "Interest Income".into(),
        amount: 100.0,
        tracking_option: "".into(),
    });
    assert!(report.account_identities().is_err());
    let _ = report.gst_inclusive(Some(100.0));

    let server = McpServer::open(dir.path()).unwrap();
    let mut out = Vec::new();
    server.serve(b"{bad json\n".as_slice(), &mut out).unwrap();
    assert!(!out.is_empty());

    let base_yaml = include_str!("model.yaml");
    let with_profile = base_yaml.replace(
        "working_capital: {dso_days: 15, dpo_days: 15, dio_days: 0}",
        "working_capital: {dpo_days: 15, dio_days: 0, collection_profile: [0.5, 0.5]}",
    );
    let _ = model_assumptions(&with_profile, Some(base_yaml)).unwrap();
    assert!(workbook::build(&with_profile, None).is_err());

    let with_replenish = base_yaml.replace(
        "working_capital: {dso_days: 15, dpo_days: 15, dio_days: 0}",
        "working_capital: {dso_days: 15, dpo_days: 15, dio_days: 0, inventory_basis: replenishment}",
    );
    assert!(workbook::build(&with_replenish, None).is_err());
}
