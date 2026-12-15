use std::{fs, path::Path, process::Command};

use rust_xlsxwriter::{ExcelDateTime, Format, Workbook};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::run;

fn receipt(args: &[&str], status: i32) -> Value {
    let output = run(args);
    assert_eq!(output.status.code(), Some(status), "{args:?}: {output:?}");
    assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["ok"], status == 0, "{args:?}: {value}");
    value
}

fn write(root: &Path, name: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn inspection_reports_order_classification_and_a_real_truncation() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    for name in [
        "AR Aging.CSV",
        "Bank strategy.md",
        "Notes.md",
        "Proﬁt Loss.XLSX",
        "README",
        "other.parquet",
        "a/Trial Balance.pdf",
        "z/SKU.xml",
        "z/AP_aging.tsv",
        ".hidden/AP_aging.csv",
        "build/AP_aging.csv",
    ] {
        write(folder.path(), name, b"four");
    }
    #[cfg(unix)]
    let outside = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        write(outside.path(), "ledger.csv", "outside");
        symlink(
            outside.path().join("ledger.csv"),
            folder.path().join("external.csv"),
        )
        .unwrap();
        symlink("missing.csv", folder.path().join("broken.csv")).unwrap();
        symlink("a", folder.path().join("folder.csv")).unwrap();
        symlink("AR Aging.CSV", folder.path().join("alias.csv")).unwrap();
    }

    let receipt = |args: &[&str]| receipt(args, 0)["data"].clone();
    let full = receipt(&["inspect-data", root]);
    let files = [
        ("AR Aging.CSV", "ar_aging"),
        ("Bank strategy.md", "cash_and_bank"),
        ("Proﬁt Loss.XLSX", "profit_and_loss"),
        #[cfg(unix)]
        ("alias.csv", "unclassified"),
        ("other.parquet", "unclassified"),
        ("a/Trial Balance.pdf", "balance_sheet"),
        ("z/AP_aging.tsv", "ap_aging"),
        ("z/SKU.xml", "inventory"),
    ];
    let count = files.len();
    assert_eq!(full["file_count"], count);
    assert_eq!(full["max_files"], 500);
    assert_eq!(full["truncated"], false);
    assert_eq!(full["writes_performed"], false);
    assert_eq!(full["missing_priority_categories"], json!([]));
    let entries = full["files"].as_array().unwrap();
    assert_eq!(entries.len(), count);
    for (entry, (path, category)) in entries.iter().zip(files) {
        assert_eq!(entry["path"], path);
        assert_eq!(entry["category"], category);
        assert_eq!(entry["bytes"], 4);
    }
    assert_eq!(full["files"][0]["extension"], ".csv");
    assert_eq!(full["files"][0]["signals"], json!(["ar aging", "ar_aging"]));
    let limit = format!("--max-files={count}");
    assert_eq!(receipt(&["inspect-data", root, &limit])["truncated"], false);
    let first = receipt(&["inspect-data", "--max-files", "+0_1", root]);
    assert_eq!(first["files"], json!([full["files"][0]]));
    assert_eq!(first["category_counts"], json!({"ar_aging": 1}));
    assert_eq!(first["file_count"], 1);
    assert_eq!(first["truncated"], true);
    assert_eq!(
        first["missing_priority_categories"],
        json!(["ap_aging", "balance_sheet", "inventory", "profit_and_loss"])
    );

    let output = Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
        .current_dir(folder.path())
        .arg("inspect-data")
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    let from_cwd: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(from_cwd["data"], full);
}

#[test]
fn inspection_and_profile_distinguish_usage_from_read_failures() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    let missing = folder.path().join("absent/subdir");
    let report = receipt(&["inspect-data", missing.to_str().unwrap()], 1);
    assert_eq!(report["error"]["type"], "path_not_found");
    assert_eq!(
        report["error"]["message"],
        "inspection path is not a directory"
    );
    let result = receipt(&["source-profile", root, "--file=absent.csv"], 1);
    assert_eq!(result["error"]["type"], "profile_failed");
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .ends_with("absent.csv")
    );

    for (args, message) in [
        (
            &["inspect-data", root, "--max-files=-1"][..],
            "--max-files must be at least 1",
        ),
        (
            &["inspect-data", root, "--max-files=1_"][..],
            "invalid int value",
        ),
        (
            &["inspect-data", root, "--max-files", "--"][..],
            "expected one argument",
        ),
        (
            &["inspect-data", root, "--bogus"][..],
            "unrecognized arguments: --bogus",
        ),
        (
            &["inspect-data", "--", root, "extra"][..],
            "unrecognized arguments: extra",
        ),
        (
            &["source-profile", root][..],
            "the following arguments are required: --file",
        ),
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let usage: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(usage["error"]["type"], "usage_error");
        assert!(
            usage["error"]["message"]
                .as_str()
                .unwrap()
                .contains(message),
            "{usage}"
        );
    }
    for (command, flag) in [
        ("inspect-data", "--max-files"),
        ("source-profile", "--file"),
    ] {
        let output = run(&[command, "--help"]);
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        let help = str::from_utf8(&output.stdout).unwrap();
        assert!(help.starts_with(&format!("Usage: au-fpa-pack {command}")));
        assert!(help.contains(flag), "{help}");
    }
}

#[test]
fn delimited_profiles_match_typed_duplicates_and_missing_values() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    // These expectations come from the Python workbench's synthetic table comparison.
    for (name, contents, columns, rows, duplicates, empty) in [
        (
            "quoted.tsv",
            "a\tb\n\"line 1\r\nline 2\"\t2\n\"line 1\r\nline 2\"\t02\n\"inside\tcell\"\t#N/A\n",
            json!(["a", "b"]),
            3,
            1,
            json!({"a": 0, "b": 1}),
        ),
        (
            "numeric.csv",
            "n,b\n+01,TRUE\n001,True\n1,true\n-0,false\n0,False\n",
            json!(["n", "b"]),
            5,
            3,
            json!({"n": 0, "b": 0}),
        ),
        (
            "header.csv",
            "a,a,a.1,,Unnamed: 3\n1,1,2,2,3\n",
            json!(["a", "a.2", "a.1", "Unnamed: 3.1", "Unnamed: 3"]),
            1,
            0,
            json!({"a": 0, "a.2": 0, "a.1": 0, "Unnamed: 3.1": 0, "Unnamed: 3": 0}),
        ),
        (
            "index.csv",
            "a,b\nfirst,10,9\nsecond,10,9\nthird,10\n",
            json!(["a", "b"]),
            3,
            1,
            json!({"a": 0, "b": 1}),
        ),
        (
            "precision.csv",
            "n\n9007199254740992\n9007199254740993\n\"\"\n",
            json!(["n"]),
            3,
            1,
            json!({"n": 1}),
        ),
        (
            "unsigned.csv",
            "n\n18446744073709551615\n018446744073709551615\n-1\nNone\n",
            json!(["n"]),
            4,
            0,
            json!({"n": 0}),
        ),
        (
            "large.csv",
            "n\n18446744073709551616\n018446744073709551616\n1.0\nNone\n",
            json!(["n"]),
            4,
            0,
            json!({"n": 0}),
        ),
        (
            "infinity.csv",
            "n\nINF\n+inf\n-Infinity\n1e309\n",
            json!(["n"]),
            4,
            2,
            json!({"n": 0}),
        ),
        (
            "object.csv",
            "value,n\n01,1\n1,1\nText,2\n01,1\n",
            json!(["value", "n"]),
            4,
            1,
            json!({"value": 0, "n": 0}),
        ),
    ] {
        write(folder.path(), name, contents);
        let flag = format!("--file={name}");
        let report = receipt(&["source-profile", root, &flag], 0);
        let data = &report["data"];
        assert_eq!(data["columns"], columns, "{name}");
        assert_eq!(data["rows"], rows, "{name}");
        assert_eq!(data["duplicate_rows"], duplicates, "{name}");
        assert_eq!(data["empty_by_column"], empty, "{name}");
        assert_eq!(data["writes_performed"], false, "{name}");
        assert_eq!(
            fs::read(folder.path().join(name)).unwrap(),
            contents.as_bytes()
        );
    }
}

#[test]
fn workbook_profiles_count_temporal_types_and_use_the_first_worksheet() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    let clock = ExcelDateTime::from_hms(12, 0, 0.25).unwrap();
    let duration = ExcelDateTime::from_hms(36, 0, 0.25).unwrap();
    let datetime = ExcelDateTime::from_ymd(2026, 9, 2).unwrap();
    let time_format = Format::new().set_num_format("hh:mm:ss.000");
    let duration_format = Format::new().set_num_format("[h]:mm:ss.000");
    let date_format = Format::new().set_num_format("yyyy-mm-dd");
    let mut book = Workbook::new();
    let first = book.add_worksheet();
    first.write_string(0, 0, "When").unwrap();
    first.write_number(0, 1, 1.5).unwrap();
    first.write_boolean(0, 2, false).unwrap();
    first
        .write_datetime_with_format(1, 0, &clock, &time_format)
        .unwrap();
    first
        .write_datetime_with_format(2, 0, &duration, &duration_format)
        .unwrap();
    first
        .write_datetime_with_format(3, 0, &duration, &duration_format)
        .unwrap();
    first
        .write_datetime_with_format(4, 0, &datetime, &date_format)
        .unwrap();
    for row in 1..=4 {
        first.write_number(row, 1, 7.0).unwrap();
        first.write_boolean(row, 2, true).unwrap();
    }
    book.add_worksheet().write_string(0, 0, "Ignore").unwrap();
    book.save(folder.path().join("times.xlsx")).unwrap();

    let mut sparse = Workbook::new();
    let sheet = sparse.add_worksheet();
    sheet.write_string(2, 1, "Heading").unwrap();
    sheet.write_number(4, 2, 4).unwrap();
    sheet.write_number(6, 2, 4).unwrap();
    sparse.save(folder.path().join("sparse.xlsx")).unwrap();
    Workbook::new()
        .save(folder.path().join("empty.xlsx"))
        .unwrap();

    for (name, columns, rows, duplicates, empty) in [
        (
            "times.xlsx",
            json!(["When", "1.5", "False"]),
            4,
            1,
            json!({"When": 0, "1.5": 0, "False": 0}),
        ),
        (
            "sparse.xlsx",
            json!(["Unnamed: 0", "Unnamed: 1", "Unnamed: 2"]),
            6,
            3,
            json!({"Unnamed: 0": 6, "Unnamed: 1": 5, "Unnamed: 2": 4}),
        ),
        ("empty.xlsx", json!([]), 0, 0, json!({})),
    ] {
        let data = receipt(&["source-profile", root, "--file", name], 0)["data"].clone();
        assert_eq!(data["columns"], columns, "{name}");
        assert_eq!(data["rows"], rows, "{name}");
        assert_eq!(data["duplicate_rows"], duplicates, "{name}");
        assert_eq!(data["empty_by_column"], empty, "{name}");
    }
}

#[test]
fn profiles_reject_incomplete_tables_with_a_read_only_failure_receipt() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    for (name, raw, message) in [
        (
            "wide.csv",
            &b"a,b\n1,2\n3,4,5\n"[..],
            "Expected 2 fields in line 3",
        ),
        ("bad.csv", &b"a,b\n\xff,2\n"[..], "UTF-8"),
        ("empty.tsv", &b"\r\n"[..], "No columns to parse"),
        ("unknown.json", &b"{}"[..], "supports CSV, TSV"),
        (
            "broken.xlsx",
            &b"not a workbook"[..],
            "Excel file format cannot be determined",
        ),
    ] {
        write(folder.path(), name, raw);
        let report = receipt(&["source-profile", root, "--file", name], 1);
        assert_eq!(report["error"]["type"], "profile_failed", "{name}");
        assert!(
            report["error"]["message"]
                .as_str()
                .unwrap()
                .contains(message),
            "{report}"
        );
        assert!(report.get("data").is_none(), "{report}");
        assert_eq!(fs::read(folder.path().join(name)).unwrap(), raw);
    }
    fs::create_dir(folder.path().join("directory.csv")).unwrap();
    let report = receipt(&["source-profile", root, "--file", "directory.csv"], 1);
    assert_eq!(report["error"]["message"], "source path is not a file");
}

fn ledger() -> TempDir {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    receipt(&["init", root, "--business-name", "Synthetic Ledgers"], 0);
    receipt(
        &[
            "source-register",
            root,
            "--source-id",
            "ledger",
            "--kind",
            "local_file",
            "--location",
            "actuals.csv",
            "--entity",
            "Fixture",
            "--currency",
            "AUD",
            "--extraction-method",
            "synthetic",
        ],
        0,
    );
    for (account, target) in [
        ("Sales", "revenue"),
        ("Online", "revenue"),
        ("Rental", "lease_income"),
    ] {
        receipt(
            &[
                "mapping-register",
                root,
                "--source-id",
                "ledger",
                "--source-value",
                account,
                "--target",
                target,
            ],
            0,
        );
    }
    receipt(
        &[
            "mapping-register",
            root,
            "--source-id",
            "ledger",
            "--source-value",
            "Transfers",
            "--status",
            "ignored",
            "--rationale",
            "Internal movement",
        ],
        0,
    );
    folder
}

fn reconcile(root: &Path, extra: &[&str], status: i32) -> Value {
    let mut args = vec![
        "reconcile-source",
        root.to_str().unwrap(),
        "--source-id",
        "ledger",
    ];
    args.extend(extra);
    receipt(&args, status)
}

#[test]
fn registry_reads_filter_saved_records_without_rewriting_them() {
    let folder = ledger();
    let root = folder.path().to_str().unwrap();
    let sources = receipt(&["source-list", "--kind=local_file", "--", root], 0);
    let records = &sources["data"];
    assert_eq!(records["writes_performed"], false);
    assert_eq!(records["source_count"], 1);
    assert_eq!(records["sources"][0]["source_id"], "ledger");
    assert_eq!(
        receipt(&["source-list", root, "--kind", "api"], 0)["data"]["source_count"],
        0
    );
    let list = |id, status| {
        receipt(
            &["mapping-list", root, "--source-id", id, "--status", status],
            0,
        )
    };
    let ignored = list("ledger", "ignored");
    assert_eq!(ignored["data"]["writes_performed"], false);
    assert_eq!(ignored["data"]["mapping_count"], 1);
    assert_eq!(ignored["data"]["mappings"][0]["source_value"], "Transfers");
    assert_eq!(list("ledger", "mapped")["data"]["mapping_count"], 3);
    assert_eq!(list("other", "mapped")["data"]["mapping_count"], 0);
    for (command, data, kind) in [
        ("source-list", records, "invalid_source_registry"),
        ("mapping-list", &ignored["data"], "invalid_mapping_registry"),
    ] {
        let path = data["registry_path"].as_str().unwrap();
        fs::write(path, "[broken").unwrap();
        assert_eq!(receipt(&[command, root], 1)["error"]["type"], kind);
        assert_eq!(fs::read_to_string(path).unwrap(), "[broken");
    }
}

#[test]
fn registry_commands_require_an_initialised_workspace_before_writing() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    assert_eq!(receipt(&["status", root], 0)["data"]["initialized"], false);
    for request in [
        "source-register --source-id a --kind api --location a --entity a --currency AUD --extraction-method manual",
        "source-list",
        "mapping-register --source-id a --source-value b",
        "mapping-list",
        "intake-next",
        "intake-record --key a --answer b --source-type user",
        "entrypoint-register --name a --kind report --description b --command-json []",
        "entrypoint-list",
        "correction-record --slug a --type parametric --target b --date 2026-01-01",
        "correction-list",
        "experiment-list",
        "scorecard-render",
        "context-pack --task a",
        "connector-list",
        "connector-scaffold --name a --source-id b --description c --auth-method none --fixture d",
        "connector-validate --name a",
        "onboarding-render --proposal-summary a",
        "reconcile-source --source-id a",
    ] {
        let mut args: Vec<_> = request.split_whitespace().collect();
        args.push(root);
        let error = &receipt(&args, 1)["error"];
        assert_eq!(error["type"], "workspace_not_initialized", "{request}");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .starts_with("initialize the company workspace before ")
        );
    }
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
}

#[test]
fn registry_help_and_usage_errors_need_no_workspace() {
    let help = run(&["mapping-register", "--help"]);
    assert!(help.status.success() && help.stderr.is_empty());
    let text = String::from_utf8(help.stdout).unwrap();
    for flag in ["--source-id VALUE", "[--target VALUE]", "[--overwrite]"] {
        assert!(text.contains(flag), "{text}");
    }
    for (args, message) in [
        ("mapping-register --s", "ambiguous option"),
        (
            "mapping-register --overwrite=yes",
            "ignored explicit argument",
        ),
        ("mapping-list --status pending", "invalid choice"),
        ("mapping-list --status", "expected one argument"),
        ("mapping-list --missing", "unrecognized arguments"),
        (
            "mapping-register --source-id ledger",
            "required: --source-value",
        ),
        ("intake-next --limit=1.5", "invalid int value"),
        ("intake-next --limit=1__2", "invalid int value"),
        ("status -- first second", "unrecognized arguments: second"),
    ] {
        let output = run(&args.split_whitespace().collect::<Vec<_>>());
        assert_eq!(output.status.code(), Some(2), "{args}: {output:?}");
        assert!(output.stdout.is_empty());
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["error"]["type"], "usage_error");
        assert!(
            error["error"]["message"]
                .as_str()
                .unwrap()
                .contains(message),
            "{error}"
        );
    }
}

#[test]
fn direct_ledger_calls_validate_rule_values_even_without_a_saved_registry() {
    use au_fpa_pack::{MappingRule, flat_actuals_table, reconcile_account_table};

    let dir = TempDir::new().unwrap();
    let file = dir.path().join("sales.csv");
    fs::write(&file, "Account,Amount,Period\nSales,12.50,2026-07\n").unwrap();
    let check = |rules: &[MappingRule]| {
        reconcile_account_table(
            &file,
            "ledger",
            rules,
            Default::default(),
            Default::default(),
        )
    };
    assert!(
        reconcile_account_table(&file, "", &[], Default::default(), Default::default()).is_err()
    );
    let monthly = |rules: &[MappingRule]| {
        flat_actuals_table(&file, "ledger", rules, Default::default(), "Period")
    };
    let rule = MappingRule {
        source_id: "ledger".into(),
        source_value: "Sales".into(),
        target: "sales".into(),
        status: "mapped".into(),
        rationale: String::new(),
    };
    let padded = MappingRule {
        source_value: " Sales ".into(),
        target: " sales ".into(),
        ..rule.clone()
    };
    let mut invalid = vec![
        vec![rule.clone(), padded.clone()],
        vec![MappingRule {
            source_value: " ".into(),
            ..rule.clone()
        }],
    ];
    for (status, target) in [("pending", "sales"), ("ignored", ""), ("mapped", " ")] {
        invalid.push(vec![MappingRule {
            status: status.into(),
            target: target.into(),
            ..rule.clone()
        }]);
    }
    for rules in invalid {
        assert!(check(&rules).is_err(), "{rules:?}");
        assert!(monthly(&rules).is_err(), "{rules:?}");
    }
    let result = check(std::slice::from_ref(&padded)).unwrap();
    assert!(result.passed);
    assert_eq!(result.mapped_totals["sales"], 12.5);
    assert!(monthly(&[padded]).unwrap().passed);
}

#[test]
fn reconciliation_refuses_ambiguous_or_unusable_controls() {
    let folder = ledger();
    let root = folder.path();
    write(root, "actuals.csv", "Account,Amount\nSales,5\n");
    for (expected, message) in [
        (
            r#"{"sales":1,"\u0073ales":2}"#,
            "duplicate expected account: sales",
        ),
        (r#"{"sales":"1"}"#, "finite numeric totals"),
        (r#"{"sales":1e999}"#, "finite numeric totals"),
        ("[]", "expected"),
        ("{} {}", "trailing"),
    ] {
        let failure = reconcile(root, &["--expected-json", expected], 1);
        assert!(
            failure["error"]["message"]
                .as_str()
                .unwrap()
                .contains(message),
            "{failure}"
        );
    }
    let conflicting = reconcile(
        root,
        &["--period-column", "Month", "--expected-json", "{}"],
        1,
    );
    assert!(
        conflicting["error"]["message"]
            .as_str()
            .unwrap()
            .contains("takes no --expected-json")
    );
    let unknown = receipt(
        &[
            "reconcile-source",
            root.to_str().unwrap(),
            "--source-id",
            "missing",
        ],
        1,
    );
    assert_eq!(unknown["error"]["type"], "source_not_found");
}

#[test]
fn control_totals_match_the_monthly_ledger_when_large_postings_cancel() {
    let folder = ledger();
    let root = folder.path();
    receipt(
        &[
            "mapping-register",
            root.to_str().unwrap(),
            "--source-id",
            "ledger",
            "--source-value",
            "Refunds",
            "--target",
            "revenue",
        ],
        0,
    );
    let header = "Account,Period,Amount\n";
    let postings = [
        "Sales,2026-07,140737488355328\n",
        "Online,2026-07,0.01\n",
        "Refunds,2026-07,-140737488355328\n",
    ];
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let csv = format!("{header}{}", order.map(|i| postings[i]).concat());
        write(root, "actuals.csv", &csv);
        let monthly = reconcile(root, &["--period-column", "Period"], 0);
        let cent = &monthly["data"]["actuals"]["revenue"]["2026-07"];
        assert_eq!(cent, 0.01);
        for (expected, status) in [(r#"{"revenue":0.01}"#, 0), (r#"{"revenue":0}"#, 1)] {
            let report = reconcile(root, &["--expected-json", expected], status);
            let data = &report["data"];
            assert_eq!(&data["mapped_totals"]["revenue"], cent);
            assert_eq!(&data["mapped_total"], cent);
            assert_eq!(&data["source_total"], cent);
            assert_eq!(data["passed"], status == 0);
        }
        assert_eq!(fs::read_to_string(root.join("actuals.csv")).unwrap(), csv);
    }
}

#[test]
fn controls_compare_original_postings_before_rounding() {
    let folder = ledger();
    let root = folder.path();
    for (rows, expected, gap, status) in [
        ("Sales,1000000000000000.2", "1000000000000000.25", 0.0, 0),
        ("Sales,1000000000000000.3", "1000000000000000.25", 0.1, 1),
        ("Sales,0.005\nOnline,1e-1024", "0", 0.005, 1),
        ("Sales,0.005\nOnline,-1e-1024", "0", 0.005, 0),
        ("Sales,10000000.005", "10000000", 0.005, 0),
        (
            "Sales,\"($10,000,000.05)\"\nOnline,(٥e-3)",
            "-10000000.05",
            -0.005,
            0,
        ),
        (
            "Sales,20000000.10\nOnline,-10000000.045",
            "10000000.05",
            0.005,
            0,
        ),
        ("Sales,10000000.00500000001", "10000000", 0.00500000001, 1),
        ("Sales,140737488355328.01", "140737488355328", 0.01, 1),
    ] {
        write(root, "actuals.csv", format!("Account,Amount\n{rows}\n"));
        let control = format!(r#"{{"revenue":{expected}}}"#);
        let report = reconcile(root, &["--expected-json", &control], status);
        assert_eq!(report["data"]["passed"], status == 0);
        assert_eq!(report["data"]["variances"]["revenue"]["variance"], gap);
    }
}

#[test]
fn exact_control_limits_include_equality_and_refuse_underflow() {
    let folder = ledger();
    let root = folder.path();
    for (amount, tolerance, status) in [
        ("-10.00000000001", "0", 1),
        ("-10.1", "0.01", 0),
        ("-10.100000000000000000001", "0.01", 1),
        ("1e-1000000000", "0", 1),
    ] {
        write(
            root,
            "actuals.csv",
            format!("Account,Amount\nSales,{amount}\n"),
        );
        let report = reconcile(
            root,
            &[
                "--expected-json",
                r#"{"revenue":-10}"#,
                "--abs-tolerance",
                "0",
                "--tolerance",
                tolerance,
            ],
            status,
        );
        if amount.starts_with("1e") {
            assert!(report.to_string().contains("control amount out of range"));
        } else {
            assert_eq!(report["data"]["passed"], status == 0);
        }
    }
}

#[test]
fn ledger_totals_round_after_cancelling_postings() {
    let folder = ledger();
    let root = folder.path();
    write(
        root,
        "actuals.csv",
        "Account,Period,Amount\nSales,2026-07,140737488355328.01\nOnline,2026-07,-140737488355328\n",
    );
    let report = reconcile(
        root,
        &[
            "--expected-json",
            r#"{"revenue":0.01}"#,
            "--abs-tolerance",
            "0",
        ],
        0,
    );
    for key in ["source_total", "mapped_total"] {
        assert_eq!(report["data"][key], 0.01);
    }
    assert_eq!(report["data"]["mapped_totals"]["revenue"], 0.01);
    let monthly = reconcile(root, &["--period-column", "Period"], 0);
    assert_eq!(monthly["data"]["actuals"]["revenue"]["2026-07"], 0.01);
}

#[test]
fn combined_ledger_totals_round_only_once_and_refuse_overflow() {
    let folder = ledger();
    let root = folder.path();
    write(
        root,
        "actuals.csv",
        "Account,Amount\nSales,140737488355328.01\nRental,-140737488355328\n",
    );
    let result = reconcile(
        root,
        &[
            "--expected-json",
            r#"{"revenue":140737488355328,"lease_income":-140737488355328}"#,
        ],
        1,
    );
    assert_eq!(result["data"]["mapped_total"], 0.01);
    for (rows, message) in [
        ("Sales,1e308\nRental,1e308", "source total"),
        (
            "Sales,1e308\nTransfers,-1e308\nRental,1e308",
            "mapped total",
        ),
    ] {
        write(root, "actuals.csv", format!("Account,Amount\n{rows}\n"));
        let result = reconcile(root, &[], 1);
        assert!(
            result
                .to_string()
                .contains(&format!("{message} must be finite"))
        );
        assert!(result.get("data").is_none());
    }
}

#[test]
fn exact_controls_retain_tiny_postings_until_comparison() {
    let folder = ledger();
    let root = folder.path();
    let expected = ["--expected-json", r#"{"revenue":0}"#];
    let exact = [expected[0], expected[1], "--abs-tolerance", "0"];
    write(root, "actuals.csv", "Account,Amount\nSales,1e-324\n");
    assert_eq!(reconcile(root, &expected, 0)["data"]["passed"], true);
    assert_eq!(reconcile(root, &exact, 1)["data"]["passed"], false);
    write(
        root,
        "actuals.csv",
        "Account,Amount\nSales,1e-324\nOnline,-1e-324\n",
    );
    assert_eq!(reconcile(root, &exact, 0)["data"]["passed"], true);
}

#[test]
fn relative_control_uses_the_unrounded_gap_and_accepts_zero_at_any_scale() {
    let folder = ledger();
    let root = folder.path();
    write(
        root,
        "actuals.csv",
        "Account,Amount\nSales,7e-324\nOnline,0e-999999999999999999999\n",
    );
    let report = reconcile(
        root,
        &[
            "--expected-json",
            r#"{"revenue":5e-324}"#,
            "--abs-tolerance",
            "0",
            "--tolerance",
            "0.39",
        ],
        1,
    );
    assert_eq!(report["data"]["variances"]["revenue"]["variance_pct"], 0.4);
}

#[test]
fn duplicate_and_overflowing_accounts_cannot_pass_controls() {
    let folder = ledger();
    let root = folder.path();
    write(root, "actuals.csv", "Account,Amount\nSales,20\nSales,-20\n");
    let duplicate = reconcile(root, &["--expected-json", r#"{"revenue":0}"#], 1);
    assert_eq!(duplicate["data"]["duplicates"], json!(["Sales"]));
    write(
        root,
        "actuals.csv",
        "Account,Amount\nSales,1e308\nTransfers,-1e308\nOnline,1e308\n",
    );
    let overflow = reconcile(root, &[], 1);
    assert!(
        overflow["error"]["message"]
            .as_str()
            .unwrap()
            .contains("mapped total for 'revenue' must be finite")
    );
    assert!(overflow.get("data").is_none());
    for controls in [
        au_fpa_pack::ReconciliationControls {
            tolerance: -0.1,
            ..Default::default()
        },
        au_fpa_pack::ReconciliationControls {
            abs_tolerance: -0.1,
            ..Default::default()
        },
    ] {
        assert!(controls.validate_tolerances().is_err());
    }
}

#[test]
fn monthly_source_reconciliation_preserves_partial_evidence_and_precise_sums() {
    let folder = ledger();
    let root = folder.path();
    let header = "Account,Period,Amount\n";
    let cases = [
        (
            "rollover.csv",
            "Sales,2026-01,19\nRental,2025-12,11\nOnline,2026-01,3\nOther,2026-01,4\n",
            json!(["2025-12", "2026-01"]),
            json!([]),
            json!([]),
            json!(["Other"]),
            json!([]),
            json!({"revenue": {"2025-12": 0.0, "2026-01": 22.0}, "lease_income": {"2025-12": 11.0, "2026-01": 0.0}}),
            0,
        ),
        (
            "only-gap.csv",
            "Sales,2026-01,100\nSales,2026-03,5\n",
            json!(["2026-01", "2026-02", "2026-03"]),
            json!(["2026-02"]),
            json!([]),
            json!([]),
            json!([]),
            json!({"revenue": {"2026-01": 100.0, "2026-02": 0.0, "2026-03": 5.0}}),
            1,
        ),
        (
            "gaps.csv",
            "Sales,2026-01,100\nSales,2026-01,1\nTransfers,2026-03,7\nOther,2026-03,5\n",
            json!(["2026-01", "2026-02", "2026-03"]),
            json!(["2026-02"]),
            json!(["Sales 2026-01"]),
            json!(["Other"]),
            json!(["Transfers"]),
            json!({"revenue": {"2026-01": 101.0, "2026-02": 0.0, "2026-03": 0.0}}),
            1,
        ),
        (
            "precise.csv",
            "Sales,2026-01,1e16\nSales,2026-01,1\nSales,2026-01,-1e16\n",
            json!(["2026-01"]),
            json!([]),
            json!(["Sales 2026-01"]),
            json!([]),
            json!([]),
            json!({"revenue": {"2026-01": 1.0}}),
            1,
        ),
    ];
    for (name, rows, periods, missing, duplicates, unmapped, ignored, actuals, status) in cases {
        let csv = format!("{header}{rows}");
        write(root, name, &csv);
        let args = ["--file", name, "--period-column", "Period"];
        if name == "rollover.csv" {
            assert_eq!(reconcile(root, &args, 1)["data"]["unmapped"], unmapped);
        }
        let report = reconcile(root, &[&args[..], &["--allow-unmapped"]].concat(), status);
        let data = &report["data"];
        assert_eq!(data["passed"], status == 0, "{name}");
        assert_eq!(data["periods"], periods, "{name}");
        assert_eq!(data["missing_periods"], missing, "{name}");
        assert_eq!(data["duplicates"], duplicates, "{name}");
        assert_eq!(data["unmapped"], unmapped, "{name}");
        assert_eq!(data["ignored"], ignored, "{name}");
        assert_eq!(data["actuals"], actuals, "{name}");
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), csv);
    }
}

#[test]
fn source_reconciliation_requires_complete_controls_and_rejects_malformed_inputs() {
    let folder = ledger();
    let root = folder.path();
    let valid = "Account,Amount\n Sales ,\"$1,234.50\"\nRental,(25.00)\nTransfers,9\nOther,12\n";
    write(root, "actuals.csv", valid);
    let report = reconcile(root, &[], 1);
    assert_eq!(report["data"]["expected_provided"], false);
    assert_eq!(
        report["data"]["variances"]["lease_income"].get("expected"),
        Some(&Value::Null)
    );
    let matching = [
        "--expected-json",
        r#"{"revenue":1235,"lease_income":-25}"#,
        "--tolerance",
        ".001",
    ];
    assert_eq!(
        reconcile(root, &matching, 1)["data"]["unmapped"],
        json!(["Other"])
    );
    let data = reconcile(root, &[&matching[..], &["--allow-unmapped"]].concat(), 0)["data"].clone();
    assert_eq!(data["ignored"], json!(["Transfers"]));
    assert_eq!(data["source_total"], 1230.5);
    assert_eq!(data["mapped_total"], 1209.5);
    assert_eq!(data["variances"]["revenue"]["variance"], -0.5);
    assert_eq!(fs::read_to_string(root.join("actuals.csv")).unwrap(), valid);

    for (name, csv, period, message) in [
        (
            "truncated.csv",
            "Account,Amount\nSales,\"12",
            false,
            "unexpected end of data",
        ),
        (
            "trailing.csv",
            "Account,Period,Amount\n\"Sales\"x,2026-07,12\n",
            true,
            "expected after",
        ),
        (
            "missing.csv",
            "Account,Amount\nSales\n",
            false,
            "missing amount field",
        ),
        (
            "amount.csv",
            "Account,Amount\nSales,NaN\n",
            false,
            "invalid or non-finite amount",
        ),
        (
            "name.csv",
            "Account,Amount\n\n,\n,19\n",
            false,
            "missing account in source CSV",
        ),
        (
            "columns.csv",
            "Account,Amount,Amount\nSales,9,1\n",
            false,
            "duplicate source CSV columns",
        ),
        (
            "unnamed.csv",
            "Account,Amount,\nSales,9,\n",
            false,
            "unnamed source CSV columns",
        ),
        (
            "wide.csv",
            "Account,Amount\nSales,9,1\n",
            false,
            "extra fields in source CSV",
        ),
        (
            "foreign.tsv",
            "Account\tAmount\nSales\t9\n",
            false,
            "supports CSV files",
        ),
        (
            "period.csv",
            "Account,Period,Amount\nSales,2026-13,9\n",
            true,
            "must be a month",
        ),
        (
            "year.csv",
            "Account,Period,Amount\nSales,0000-01,9\n",
            true,
            "year must be in 1..9999",
        ),
        (
            "month.csv",
            "Account,Period,Amount\nSales,2026-1,9\n",
            true,
            "must be a month",
        ),
        (
            "no-rows.csv",
            "Account,Period,Amount\n",
            true,
            "source CSV has no account rows",
        ),
        (
            "overflow.csv",
            "Account,Period,Amount\nSales,2026-01,1e308\nOnline,2026-01,1e308\n",
            true,
            "2026-01 total for 'revenue' must be finite",
        ),
    ] {
        write(root, name, csv);
        let mut args = vec!["--file", name];
        if period {
            args.extend(["--period-column", "Period"]);
        }
        let report = reconcile(root, &args, 1);
        assert_eq!(report["error"]["type"], "reconciliation_failed", "{name}");
        assert!(
            report["error"]["message"]
                .as_str()
                .unwrap()
                .contains(message),
            "{report}"
        );
        assert!(report.get("data").is_none(), "{report}");
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), csv);
    }
}
