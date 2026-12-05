use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::run;

const BUDGET: &str = r#"{
  "Budgets": {
    "BudgetID": "sample-budget", "Type": "TRACKING",
    "Tracking": [{"Name": "Region", "Option": "North"}],
    "BudgetLines": [
      {"AccountID": "sales", "AccountCode": "0200", "BudgetBalances": [
        {"Period": "2026-09", "Amount": "110"},
        {"Period": "2026-08", "Amount": 100}
      ]},
      {"AccountID": "rent", "BudgetBalances": [
        {"Period": "2026-08", "Amount": 10.25},
        {"Period": "2026-09", "Amount": 12}
      ]}
    ]
  }
}"#;
const ACCOUNTS: &str = r#"{"Accounts":[
    {"AccountID":"sales","Code":"0200","Name":"Sales","Type":"REVENUE"},
    {"AccountID":"rent","Code":"0450","Name":"Rent","Type":"OVERHEADS"}
]}"#;

fn write(dir: &Path, filename: &str, contents: &str) -> PathBuf {
    let file = dir.join(filename);
    fs::write(&file, contents).unwrap();
    file
}

fn success(args: &[&str]) -> Value {
    let output = run(args);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn refusal(args: &[&str], message: &str) {
    let output = run(args);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(message),
        "{output:?}"
    );
}

#[test]
fn xero_tracking_report_keeps_each_option_and_posting_sign() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "tracking.csv",
        concat!(
            "Profit and Loss\nAccount,North,Unassigned,2026\n",
            "Income,,,\nSales (0200),100,3,6\nTotal Income,100,3,6\n",
            "Less Operating Expenses,,,\nRent (0450),12,-,4\n",
        ),
    );
    let filename = path.to_str().unwrap();
    let result = success(&["xero-report", filename, "--tracking-comparison"]);
    assert_eq!(result["rows"].as_array().unwrap().len(), 6);
    assert_eq!(
        result["rows"][1],
        json!({"code": "0200", "account": "Sales", "amount": 3., "tracking_option": ""})
    );
    assert_eq!(result["by_tracking"]["North"]["Rent"], -12.);
    assert_eq!(result["by_tracking"]["2026"]["Rent"], -4.);
    assert_eq!(result["by_tracking"]["(untracked)"]["Sales"], 3.);
    assert_eq!(result["by_account"]["Sales"], 109.);
    refusal(&["xero-report", filename], "unsupported report columns");

    let malformed = write(
        dir.path(),
        "repeated.csv",
        "Profit and Loss\nAccount,North,NORTH\n",
    );
    refusal(
        &[
            "xero-report",
            malformed.to_str().unwrap(),
            "--tracking-comparison",
        ],
        "ambiguous tracking columns",
    );
}

#[test]
fn xero_budget_cli_checks_monthly_controls_without_altering_files() {
    let dir = tempfile::tempdir().unwrap();
    let budget = write(dir.path(), "budget.json", BUDGET);
    let accounts = write(dir.path(), "accounts.json", ACCOUNTS);
    let mut args = vec![
        "xero-budget",
        budget.to_str().unwrap(),
        accounts.to_str().unwrap(),
    ];
    let result = success(&args);
    assert_eq!(result["periods"], json!(["2026-08", "2026-09"]));
    assert_eq!(result["gst_inclusive"], Value::Null);
    assert_eq!(result["reports"]["2026-08"]["rows"][0]["code"], "0200");
    assert_eq!(
        result["reports"]["2026-08"]["by_tracking"]["Region: North"]["Rent"],
        -10.25
    );
    assert_eq!(result["reports"]["2026-09"]["by_account"]["Rent"], -12.);

    let controls = write(
        dir.path(),
        "controls.json",
        r#"{"2026-08":100,"2026-09":110}"#,
    );
    args.extend(["--controls", controls.to_str().unwrap()]);
    assert_eq!(success(&args)["gst_inclusive"], false);
    fs::write(&controls, r#"{"2026-09":100}"#).unwrap();
    assert_eq!(success(&args)["gst_inclusive"], true);
    fs::write(&controls, r#"{"2026-08":100,"2026-09":100}"#).unwrap();
    refusal(&args, "mixed GST basis");
    fs::write(&controls, r#"{"2026-08":100,"2026-08":110}"#).unwrap();
    refusal(&args, "JSON object repeats ['2026-08']");
    fs::write(&controls, r#"{"2026-10":100}"#).unwrap();
    refusal(
        &args,
        "controls name months outside the budget: ['2026-10']",
    );
    assert_eq!(fs::read_to_string(budget).unwrap(), BUDGET);
    assert_eq!(fs::read_to_string(accounts).unwrap(), ACCOUNTS);
}

#[test]
fn xero_budget_refuses_ambiguous_responses_before_output() {
    let dir = tempfile::tempdir().unwrap();
    let budget = dir.path().join("budget.json");
    let accounts = write(dir.path(), "accounts.json", ACCOUNTS);
    let args = [
        "xero-budget",
        budget.to_str().unwrap(),
        accounts.to_str().unwrap(),
    ];
    for (before, after, message) in [
        (
            r#""Amount": 100"#,
            r#""Amount": 100, "Amount": 80"#,
            "JSON object repeats ['Amount']",
        ),
        (
            r#""Amount": 100"#,
            r#""Amount": 100, "UnitAmount": null"#,
            "UnitAmount",
        ),
        (
            r#""Amount": 100"#,
            r#""Amount": "1e2""#,
            "not a plain finite number",
        ),
        (
            r#""Amount": 100"#,
            r#""Amount": true"#,
            "not a plain finite number",
        ),
        (
            r#""AccountCode": "0200""#,
            r#""AccountCode": "200""#,
            "differs from the chart",
        ),
        (
            r#""Period": "2026-08", "Amount": 100"#,
            r#""Period": "2026-10", "Amount": 100"#,
            "missing periods",
        ),
    ] {
        let invalid = BUDGET.replace(before, after);
        fs::write(&budget, &invalid).unwrap();
        refusal(&args, message);
        assert_eq!(fs::read_to_string(&budget).unwrap(), invalid);
    }
}

#[test]
fn xero_reimport_compares_export_identity_and_provenance() {
    let dir = tempfile::tempdir().unwrap();
    let exports = dir.path().join("exports");
    fs::create_dir(&exports).unwrap();
    let previous = "Code,Account,Amount,Tracking Option\n090,Bank,5,\n0200,Sales,14,North\n";
    let current =
        "Code,Account,Amount,Tracking Option\n0200,Product sales,14,South\n0201,Other sales,0,\n";
    let old = write(&exports, "old.csv", previous);
    let new = write(&exports, "new.csv", current);
    let source = json!({
        "source_id":"xero","kind":"local_file","location":"new.csv","entity":"Warehouse",
        "currency":"AUD","extraction_method":"CSV export","periods":["2026-08"]
    });
    let mut before = source.clone();
    before["location"] = json!("old.csv");
    let mut metadata = json!({
        "previous":{"report":"old.csv","source":before},
        "current":{"report":"new.csv","source":source},
        "previous_mappings":[{"source_id":"xero","source_value":"0200","target":"sales"}],
        "mappings":[{"source_id":"xero","source_value":"0200","target":"","status":"ignored","rationale":"Reviewed"}]
    });
    let config = write(&exports, "comparison.json", &metadata.to_string());
    let args = ["xero-reimport", config.to_str().unwrap()];
    let result = success(&args);
    assert_eq!(
        result["renamed"],
        json!([["0200", "Sales", "Product sales"]])
    );
    assert_eq!(result["added"][0]["code"], "0201");
    assert_eq!(result["removed"][0]["code"], "090");
    assert_eq!(result["ignored"], json!(["0200"]));
    assert_eq!(result["unmapped"], json!(["0201"]));
    assert_eq!(
        result["tracking_changed"],
        json!([["0200", ["North"], ["South"]]])
    );
    assert_eq!(result["mapping_changed"][0][1][1], "sales");
    assert_eq!(
        result["source_changed"],
        json!([["location", "old.csv", "new.csv"]])
    );
    metadata["current"]["source"]["currency"] = json!("USD");
    fs::write(&config, metadata.to_string()).unwrap();
    refusal(&args, "re-import currency differs");
    let mut positional = metadata.clone();
    positional["previous"]["source"] = json!([
        "xero",
        "local_file",
        "old.csv",
        "Warehouse",
        "AUD",
        ["2026-08"],
        "CSV export"
    ]);
    let mut positional_rules = metadata.clone();
    positional_rules["mappings"] = json!([["xero", "0200", "sales"]]);
    for malformed in [
        json!([metadata["previous"], metadata["current"]]),
        positional,
        positional_rules,
    ] {
        fs::write(&config, malformed.to_string()).unwrap();
        refusal(&args, "expected a JSON object");
    }
    assert_eq!(fs::read_to_string(old).unwrap(), previous);
    assert_eq!(fs::read_to_string(new).unwrap(), current);
}

#[test]
fn xero_report_refuses_nonfinite_aggregates_and_ambiguous_identities() {
    use au_fpa_pack::read_xero_report;

    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "report.csv",
        "Code,Account,Amount\n200,Sales,1e308\n200,Sales,1e308\n",
    );
    let report = read_xero_report(&path, false).unwrap();
    assert_eq!(report.rows.len(), 2);
    assert!(
        report
            .by_account()
            .unwrap_err()
            .contains("non-finite total")
    );
    assert!(
        report
            .by_tracking()
            .unwrap_err()
            .contains("non-finite total")
    );
    fs::write(&path, "Code,Account,Amount\n200,Sales,1\n200,Revenue,2\n").unwrap();
    let report = read_xero_report(&path, false).unwrap();
    assert!(
        report
            .account_identities()
            .unwrap_err()
            .contains("ambiguous account name")
    );
}

#[test]
fn xero_saved_reports_refuse_rows_that_can_drop_amounts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.csv");
    let header = "Profit and Loss\nAccount,Jul 2026\nIncome,\n";
    let args = ["xero-report", path.to_str().unwrap()];
    for (row, failure) in [
        ("Sales (0200),1,234\n", "extra fields in Xero report row"),
        (",100\n", "missing account in Xero report row"),
    ] {
        let csv = format!("{header}{row}");
        fs::write(&path, &csv).unwrap();
        refusal(&args, failure);
        assert_eq!(fs::read_to_string(&path).unwrap(), csv);
    }
    let balance = "Balance Sheet\n,Account,30 June 2026\nCurrent Assets,,\n,Cash (090),40\nTotal Current Assets,,40\nNet Assets,,40\n";
    fs::write(&path, balance).unwrap();
    assert_eq!(success(&args)["by_account"], json!({"Cash": 40.0}));
    fs::write(
        &path,
        balance.replace("Current Assets,,\n", "Current Assets,,100\n"),
    )
    .unwrap();
    refusal(&args, "missing account in Xero report row");
}

#[test]
fn xero_totals_keep_the_small_posting_between_opposing_balances() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "report.csv",
        concat!(
            "Code,Account,Amount,Tracking Option\n",
            "0200,Sales,1e16,East\n0200,Sales,9.99,East\n0200,Sales,-1e16,East\n",
        ),
    );
    let result = success(&["xero-report", path.to_str().unwrap()]);
    assert_eq!(result["rows"].as_array().unwrap().len(), 3);
    assert_eq!(result["by_account"]["Sales"], 9.99);
    assert_eq!(result["by_tracking"]["East"]["Sales"], 9.99);
}

#[test]
fn cash_export_carries_only_receipts_and_payments_inside_the_requested_weeks() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let balance = write(
        folder,
        "balance.csv",
        "Code,Account,Amount\n090,Bank,100\n091,Reserve,15\n820,GST,9\n",
    );
    let receivables = write(
        folder,
        "aged.csv",
        concat!(
            "Customer,Invoice,Due Date,Due\n",
            "Retail,1,30/09/2026,40\nWholesale,1,2026-10-08,25\nRetail,2,2026-10-15,50\n",
        ),
    );
    let payables = write(
        folder,
        "bills.csv",
        "Supplier,Bill Number,Due_Date,Outstanding\nPaper,3,2026-10-07,6\n",
    );
    let config = folder.join("cash.yml");
    let config = config.to_str().unwrap();
    let data = success(&[
        "cash13-from-export",
        folder.to_str().unwrap(),
        "--balance-sheet",
        balance.to_str().unwrap(),
        "--bank-account",
        "090",
        "--bank-account=Reserve",
        "--receivables",
        receivables.to_str().unwrap(),
        "--payables",
        payables.to_str().unwrap(),
        "--window-start",
        "2026-10-01",
        "--weeks=2",
        "--bas-account",
        "GST",
        "--out",
        config,
    ]);
    let data = &data["data"];
    assert_eq!(data["opening_cash"], 115.0);
    assert_eq!(data["receipts"], json!({"count": 2, "total": 65.0}));
    assert_eq!(data["disbursements"], json!({"count": 1, "total": 6.0}));
    assert_eq!(
        data["bas"],
        json!({"quarter_end": "2026-09-30", "due_date": "2026-10-28",
        "amount": -9.0, "week": null})
    );
    let assumptions = data["assumptions"].as_array().unwrap();
    assert!(assumptions.iter().any(|line| {
        line.as_str().unwrap().contains(
            "1 overdue (40.00) received in week 1 and 1 due after week 2 (50.00) left out",
        )
    }));
    let forecast = success(&["cash13", config]);
    assert_eq!(forecast["weekly"][0]["ending_cash"], 149.0);
    assert_eq!(forecast["weekly"][1]["ending_cash"], 174.0);
}

#[test]
fn cash_export_refuses_ambiguous_bank_and_aged_rows_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let balance = write(folder, "balance.csv", "Code,Account,Amount\n090,Bank,100\n");
    let aged = folder.join("aged.csv");
    let config = folder.join("cash.yml");
    let args = [
        "cash13-from-export",
        folder.to_str().unwrap(),
        "--balance-sheet",
        balance.to_str().unwrap(),
        "--bank-account",
        "090",
        "--window-start",
        "2026-10-01",
        "--out",
        config.to_str().unwrap(),
    ];
    let invalid = |options: &[&str], message: &str| {
        let args = [&args[..], options].concat();
        let output = run(&args);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["error"]["type"], "invalid_export");
        assert!(
            result["error"]["message"]
                .as_str()
                .unwrap()
                .contains(message),
            "{result}"
        );
        assert!(!config.exists());
    };
    invalid(
        &["--bank-account", "Bank"],
        "names an account already listed",
    );
    invalid(
        &["--bank-account", "missing"],
        "is not an account code or name",
    );
    for (csv, message) in [
        (
            "Customer,Invoice,Due Date,Due,Amount Due\nRetail,1,2026-10-02,4,4\n",
            "2 'amount due' columns",
        ),
        (
            "Customer,Invoice,Due Date,Recorded\nRetail,1,2026-10-02,4\n",
            "has no 'amount due' column",
        ),
        (
            "Customer,Invoice,Due Date,Due\nRetail,1,2026-10-02\n",
            "3 fields under 4 headings",
        ),
        (
            "Customer,Invoice,Due Date,Due\nTotal,,,4\n",
            "no number, due date",
        ),
        (
            "Customer,Invoice,Due Date,Due\nRetail,1,2026-10-02,-4\n",
            "apply credit notes",
        ),
        (
            "Customer,Invoice,Due Date,Due\nRetail,1,2026-10-02,unknown\n",
            "is not a number",
        ),
        (
            "Customer,Invoice,Due Date,Due\nRetail,1,2026-02-30,4\n",
            "is not YYYY-MM-DD or DD/MM/YYYY",
        ),
        (
            "Customer,Invoice,Due Date,Due\nRetail,1,2026-10-02,4\nRetail,1,2026-10-03,5\n",
            "appears twice",
        ),
    ] {
        fs::write(&aged, csv).unwrap();
        invalid(&["--receivables", aged.to_str().unwrap()], message);
        assert_eq!(fs::read_to_string(&aged).unwrap(), csv);
    }
}
