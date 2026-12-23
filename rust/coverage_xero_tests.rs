use std::collections::BTreeMap;

use chrono::NaiveDate;

use crate::{
    Cash13ExportFiles, Cash13ExportOptions, Cash13TaxOptions, MappingRule, SourceRecord,
    XeroAccountIdentity, cash13_config_from_export_files, cash13_exports, cash13_workbook,
    compare_xero_reimport, coverage_core_tests::non_utf8_os, read_xero_budget, read_xero_report,
    xero_csv, xero_report,
};

#[test]
fn xero_csv_and_report_cover_parse_totals_and_io_edges() {
    let rows = xero_csv::parse(std::path::Path::new("a.csv"), "\"unclosed", false).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].cells, ["unclosed"]);

    let dir = tempfile::tempdir().unwrap();
    // Reading a directory as a Xero report triggers non-NotFound error branch.
    assert!(read_xero_report(dir.path(), false).is_err());

    // Overflowing total in XeroReport::by_account -> finish_totals error.
    let mut rep = xero_report::XeroReport::default();
    for _ in 0..2 {
        rep.rows.push(xero_report::XeroRow {
            code: "200".into(),
            account: "Sales".into(),
            amount: f64::MAX,
            tracking_option: String::new(),
        });
    }
    assert!(rep.by_account().unwrap_err().contains("non-finite total"));

    // Tracking report with non-section blank row having wrong column count.
    let bad_track = dir.path().join("track.csv");
    std::fs::write(
        &bad_track,
        "Profit and Loss\nAccount,North,South\nIncome,,\nSales (0200),10,20\nOrphan,\n",
    )
    .unwrap();
    assert!(
        read_xero_report(&bad_track, true)
            .unwrap_err()
            .contains("wrong number of columns")
    );

    // Section row with >1 non-empty cell before value column (skips sign update).
    let multi_sec = dir.path().join("multi.csv");
    std::fs::write(
        &multi_sec,
        "Profit and Loss\nAcme\nFor the month\n\nCode,Account,2026\nX,Operating Expenses,\n200,Sales,100\n",
    )
    .unwrap();
    let parsed = read_xero_report(&multi_sec, false).unwrap();
    assert_eq!(parsed.rows.len(), 1);
}

#[test]
fn xero_budget_covers_depth_limit_empty_code_and_none_gst() {
    let dir = tempfile::tempdir().unwrap();
    let deep = format!("{}{}", "[".repeat(129), "]".repeat(129));
    let deep_path = dir.path().join("deep.json");
    let accounts_path = dir.path().join("accounts.json");
    std::fs::write(&deep_path, deep).unwrap();
    std::fs::write(&accounts_path, r#"{"Accounts":[]}"#).unwrap();
    assert!(
        read_xero_budget(&deep_path, &accounts_path)
            .unwrap_err()
            .contains("nested more than 128 levels")
    );

    let budget_path = dir.path().join("budget.json");
    std::fs::write(
        &budget_path,
        r#"{"Budgets":[{"BudgetID":"b1","Type":"OVERALL","Description":"Main","BudgetLines":[{"AccountID":"a1","AccountCode":"","BudgetBalances":[{"Period":"2026-07","Amount":100},{"Period":"2026-08","Amount":110},{"Period":"2026-09","Amount":0}]}]}]}"#,
    ).unwrap();
    std::fs::write(
        &accounts_path,
        r#"{"Accounts":[{"AccountID":"a1","Name":"Sales","Type":"REVENUE"}]}"#,
    )
    .unwrap();
    let budget = read_xero_budget(&budget_path, &accounts_path).unwrap();
    let controls = BTreeMap::from([
        ("2026-07".into(), 100.0),
        ("2026-08".into(), 100.0),
        ("2026-09".into(), 0.0),
    ]);
    assert!(
        budget
            .gst_inclusive(&controls)
            .unwrap_err()
            .contains("None")
    );
}

#[test]
fn xero_reimport_covers_bad_identity_and_unchanged_mapped_account() {
    let src = SourceRecord {
        source_id: "xero-pl".into(),
        kind: "local_file".into(),
        location: "pl.csv".into(),
        entity: "Acme".into(),
        currency: "AUD".into(),
        periods: vec!["2026-07".into()],
        extraction_method: "csv".into(),
        refreshed_at: String::new(),
        notes: String::new(),
    };
    let bad_id = [XeroAccountIdentity {
        code: String::new(),
        name: "Sales".into(),
        tracking_options: vec![],
    }];
    assert!(compare_xero_reimport(&bad_id, &bad_id, &src, &src, &[], None).is_err());

    let same = [XeroAccountIdentity {
        code: "200".into(),
        name: "Sales".into(),
        tracking_options: vec!["North".into()],
    }];
    let mapped = [MappingRule {
        source_id: "xero-pl".into(),
        source_value: "200".into(),
        target: "revenue".into(),
        status: "mapped".into(),
        rationale: String::new(),
    }];
    let cmp = compare_xero_reimport(&same, &same, &src, &src, &mapped, None).unwrap();
    assert!(cmp.renamed.is_empty() && cmp.tracking_changed.is_empty() && cmp.unmapped.is_empty());
}

fn export_opts<'a>(
    bs: &'a std::path::Path,
    ar: Option<&'a std::path::Path>,
    start: NaiveDate,
    bs_date: NaiveDate,
    weeks: usize,
) -> Cash13ExportOptions<'a> {
    Cash13ExportOptions {
        balance_sheet: bs,
        balance_sheet_date: Some(bs_date),
        bank_accounts: &["100"],
        window_start: start,
        receivables: ar,
        payables: None,
        bas_accounts: &[],
        weeks,
    }
}

#[test]
fn cash13_exports_write_config_covers_unicode_paths_and_save_errors() {
    let dir = tempfile::tempdir().unwrap();
    let bs = dir.path().join("bs.csv");
    std::fs::write(&bs, "Code,Account,Amount\n100,Bank,1000\n").unwrap();
    let ar = dir.path().join("ar.csv");
    std::fs::write(&ar, "Contact,Invoice Number,Invoice Date,Due Date,Outstanding\n   , , , , \nCafé Co,INV-1,2026-06-20,5/07/2026,250\n").unwrap();
    let opts = export_opts(
        &bs,
        Some(&ar),
        NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
        NaiveDate::from_ymd_opt(2026, 6, 30).unwrap(),
        4,
    );
    let export = cash13_config_from_export_files(
        opts,
        &Cash13TaxOptions::default(),
        &Cash13ExportFiles::default(),
    )
    .unwrap();
    assert!(export.yaml().unwrap().contains("Caf"));

    assert!(export.write_config(dir.path().join("out.txt")).is_err());
    assert!(
        export
            .write_config(dir.path().join("no_parent").join("out.yaml"))
            .is_err()
    );
    assert!(
        export
            .write_config(dir.path().join(non_utf8_os(".yaml")))
            .is_err()
    );
    let existing = dir.path().join("exists.yaml");
    std::fs::write(&existing, "x: 1\n").unwrap();
    assert!(cash13_exports::save_new(&existing, b"x: 2\n").is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let ro = dir.path().join("ro");
        std::fs::create_dir(&ro).unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o500)).unwrap();
        let res = export.write_config(ro.join("new.yaml"));
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(res.is_err());
    }
}

#[test]
fn cash13_exports_covers_bad_aged_dates() {
    let dir = tempfile::tempdir().unwrap();
    let bs = dir.path().join("bs.csv");
    std::fs::write(&bs, "Code,Account,Amount\n100,Bank,1000\n").unwrap();
    let start = NaiveDate::from_ymd_opt(2026, 7, 1).unwrap();
    let bs_date = NaiveDate::from_ymd_opt(2026, 6, 30).unwrap();
    for bad_date in ["01/ab/2026", "01/07/0000", "123/07/2026", "99/07/2026"] {
        let bad_ar = dir.path().join("bad_ar.csv");
        std::fs::write(
            &bad_ar,
            format!("Contact,Invoice Number,Due Date,Outstanding\nA,INV-1,{bad_date},100\n"),
        )
        .unwrap();
        let opts = export_opts(&bs, Some(&bad_ar), start, bs_date, 4);
        assert!(
            cash13_config_from_export_files(
                opts,
                &Cash13TaxOptions::default(),
                &Cash13ExportFiles::default()
            )
            .is_err(),
            "{bad_date}"
        );
    }
}

#[test]
fn cash13_exports_covers_paid_history_blank_rows() {
    let dir = tempfile::tempdir().unwrap();
    let bs = dir.path().join("bs.csv");
    let ar = dir.path().join("ar.csv");
    let inv = dir.path().join("inv.csv");
    let rec = dir.path().join("rec.csv");
    std::fs::write(&bs, "Code,Account,Amount\n100,Bank,1000\n").unwrap();
    std::fs::write(&ar, "Contact,Invoice Number,Invoice Date,Due Date,Outstanding\nAcme,INV-1,2026-06-20,5/07/2026,250\n").unwrap();
    std::fs::write(
        &inv,
        "invoice,customer,amount,issued_on,due_on\n , , , , \nI1,Acme,100,2026-05-01,2026-05-15\n",
    )
    .unwrap();
    std::fs::write(
        &rec,
        "invoice,received_on,amount\n , , \nI1,2026-05-20,100\n",
    )
    .unwrap();
    let start = NaiveDate::from_ymd_opt(2026, 7, 1).unwrap();
    let bs_date = NaiveDate::from_ymd_opt(2026, 6, 30).unwrap();
    let files_hist = Cash13ExportFiles {
        paid_invoices: Some(inv),
        paid_receipts: Some(rec),
        ..Default::default()
    };
    let _ = cash13_config_from_export_files(
        export_opts(&bs, Some(&ar), start, bs_date, 4),
        &Cash13TaxOptions::default(),
        &files_hist,
    )
    .unwrap();
}

#[test]
fn cash13_exports_covers_bad_payroll_late_loans_and_non_utf8_workbook() {
    let dir = tempfile::tempdir().unwrap();
    let bs = dir.path().join("bs.csv");
    std::fs::write(&bs, "Code,Account,Amount\n100,Bank,1000\n").unwrap();
    let start = NaiveDate::from_ymd_opt(2026, 7, 1).unwrap();
    let bs_date = NaiveDate::from_ymd_opt(2026, 6, 30).unwrap();

    let bad_payroll = dir.path().join("payroll.yaml");
    std::fs::write(&bad_payroll, "not_valid: [").unwrap();
    let files_bad = Cash13ExportFiles {
        payroll: Some(bad_payroll),
        ..Default::default()
    };
    assert!(
        cash13_config_from_export_files(
            export_opts(&bs, None, start, bs_date, 4),
            &Cash13TaxOptions::default(),
            &files_bad
        )
        .is_err()
    );

    let loans = dir.path().join("loans.yaml");
    std::fs::write(
        &loans,
        "- {name: L1, amount: 100, recurrence: monthly, first_payment_date: 9999-12-25}\n",
    )
    .unwrap();
    let late = export_opts(
        &bs,
        None,
        NaiveDate::from_ymd_opt(9999, 12, 25).unwrap(),
        NaiveDate::from_ymd_opt(9999, 12, 24).unwrap(),
        2,
    );
    let files_loans = Cash13ExportFiles {
        loans: Some(loans),
        ..Default::default()
    };
    assert!(
        cash13_config_from_export_files(late, &Cash13TaxOptions::default(), &files_loans).is_err()
    );

    let cfg = dir.path().join("cfg.yaml");
    std::fs::write(&cfg, "opening_cash: 100\nweeks: 2\n").unwrap();
    assert!(cash13_workbook(&cfg, dir.path().join(non_utf8_os(".xlsx")), None, false).is_err());
}
