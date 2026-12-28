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
    assert_eq!(result["period"], "");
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
fn xero_tracking_total_checks_postings_and_summaries_without_becoming_an_option() {
    let dir = tempfile::tempdir().unwrap();
    let header = "Profit and Loss\nAccount,East,Unassigned,Total\nIncome,,,\n";
    let path = write(
        dir.path(),
        "regions.csv",
        &format!(
            "{header}Sales,0.10,0.20,0.30\nTotal Income,0.10,0.20,0.30\n\
                  Operating Expenses,,,\nRent,\"1,000.00\",(5),995\nNet Profit,(999.90),5.20,(994.70)\n"
        ),
    );
    let file = path.to_str().unwrap();
    let args = ["xero-report", file, "--tracking-comparison"];
    refusal(&["xero-report", file], "unsupported report columns");
    let result = success(&args);
    assert_eq!(result["rows"].as_array().unwrap().len(), 4);
    assert_eq!(result["by_tracking"]["East"]["Sales"], 0.1);
    assert_eq!(result["by_tracking"]["(untracked)"]["Rent"], 5.);
    assert_eq!(result["by_account"]["Rent"], -995.);
    for row in [
        "Sales,1,2,4",
        "Sales,1,2,3.0000000000000001",
        "Sales,1,2,NaN",
        "Sales,1,$,1",
        "Sales,1,,1",
        "Sales,1,2,",
        "Sales,1,2",
        "Sales,1,2,3,4",
        "Total Income,1,2,2",
        "Net Profit,1,2,4",
        "Net Profit,,,",
    ] {
        fs::write(&path, format!("{header}Sales,1,2,3\n{row}\n")).unwrap();
        refusal(&args, "Xero report row 5");
    }
    fs::write(
        &path,
        "Profit and Loss\nAccount,Unassigned,Total\nSales,120,120\n",
    )
    .unwrap();
    assert_eq!(
        success(&args)["by_tracking"],
        json!({"(untracked)": {"Sales": 120.0}})
    );
    for names in ["Total", "North,Unassigned,TOTAL", "Total,Unassigned,Total"] {
        fs::write(&path, format!("Profit and Loss\nAccount,{names}\n")).unwrap();
        refusal(&args, "ambiguous tracking columns");
    }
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
    for invalid in [r#"{"2026-08":"100"}"#, r#"{"2026-08":1e999}"#] {
        fs::write(&controls, invalid).unwrap();
        refusal(
            &args,
            "budget control for '2026-08' must be a finite number",
        );
    }
    fs::write(&controls, r#"{"2026-10":100}"#).unwrap();
    refusal(
        &args,
        "controls name months outside the budget: ['2026-10']",
    );
    assert_eq!(fs::read_to_string(budget).unwrap(), BUDGET);
    assert_eq!(fs::read_to_string(accounts).unwrap(), ACCOUNTS);
}

#[test]
fn xero_budget_manager_omits_leading_months_and_archived_code() {
    let dir = tempfile::tempdir().unwrap();
    let mut data: Value = serde_json::from_str(BUDGET).unwrap();
    let budget = &mut data["Budgets"];
    budget["Type"] = json!("OVERALL");
    budget["Tracking"] = json!([]);
    // Both lines run newest first. The archived rent line has no AccountCode.
    budget["BudgetLines"][1]["BudgetBalances"] = json!([
        {"Period": "2026-09", "Amount": 0},
        {"Period": "2026-08", "Amount": 0}
    ]);
    let mut chart: Value = serde_json::from_str(ACCOUNTS).unwrap();
    chart["Accounts"][1]["Status"] = json!("ARCHIVED");
    let path = write(
        dir.path(),
        "budget.json",
        &json!({"Budgets": [budget]}).to_string(),
    );
    let accounts = write(dir.path(), "accounts.json", &chart.to_string());
    let result = success(&[
        "xero-budget",
        path.to_str().unwrap(),
        accounts.to_str().unwrap(),
    ]);

    // The CSV shows zero in July. The API has no July entry to report.
    let requested = ["2026-07", "2026-08", "2026-09"];
    assert_eq!(result["periods"], json!(requested[1..]));
    let reports = &result["reports"];
    assert_eq!(reports["2026-08"]["by_account"]["Sales"], 100.0);
    assert_eq!(reports["2026-09"]["by_account"]["Sales"], 110.0);
    let archived = &reports["2026-08"]["rows"][1];
    assert_eq!(archived["code"], "0450");
    assert_eq!(
        archived["amount"].as_f64().unwrap().to_bits(),
        0.0_f64.to_bits()
    );
}

#[test]
fn xero_budget_accepts_a_single_overall_budget_across_year_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut data: Value = serde_json::from_str(BUDGET).unwrap();
    let budget = &mut data["Budgets"];
    budget["Type"] = json!("OVERALL");
    budget["Description"] = json!("Annual plan");
    budget.as_object_mut().unwrap().remove("Tracking");
    let path = write(
        dir.path(),
        "budget.json",
        &json!({"Budgets": [budget]})
            .to_string()
            .replace("2026-08", "2026-12")
            .replace("2026-09", "2027-01"),
    );
    let chart = write(dir.path(), "chart.json", ACCOUNTS);
    let report = success(&[
        "xero-budget",
        path.to_str().unwrap(),
        chart.to_str().unwrap(),
    ]);
    assert_eq!(report["periods"], json!(["2026-12", "2027-01"]));
    assert_eq!(report["description"], "Annual plan");
    assert_eq!(
        report["reports"]["2027-01"]["rows"][0]["tracking_option"],
        ""
    );
    assert_eq!(report["reports"]["2026-12"]["by_account"]["Rent"], -10.25);
}

#[test]
fn xero_budget_checks_the_chart_and_every_line_before_returning_any_month() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.json");
    let chart = dir.path().join("chart.json");
    let args = [
        "xero-budget",
        path.to_str().unwrap(),
        chart.to_str().unwrap(),
    ];
    fs::write(&path, BUDGET).unwrap();
    for (field, value, reason) in [
        ("/Accounts/1/AccountID", Value::Null, "without an AccountID"),
        (
            "/Accounts/1/AccountID",
            json!("sales"),
            "lists account sales more than once",
        ),
        ("/Accounts/1/Code", json!(450), "code must be text"),
        ("/Accounts/1/Name", json!(" "), "has no name"),
        ("/Accounts/1/Name", json!("Sales"), "share the name"),
        ("/Accounts/1/Type", json!("BANK"), "balance-sheet account"),
        ("/Accounts/1/Type", json!("OTHER"), "unknown account type"),
    ] {
        let mut data: Value = serde_json::from_str(ACCOUNTS).unwrap();
        *data.pointer_mut(field).unwrap() = value;
        fs::write(&chart, data.to_string()).unwrap();
        refusal(&args, reason);
    }
    fs::write(&chart, ACCOUNTS).unwrap();
    for (field, value, reason) in [
        ("/Budgets", json!([{}, {}]), "expected a single budget"),
        ("/Budgets/BudgetID", Value::Null, "without a BudgetID"),
        ("/Budgets/Type", json!("LOCAL"), "unknown budget type"),
        (
            "/Budgets/Tracking",
            json!({}),
            "expected Tracking to be a list",
        ),
        ("/Budgets/Tracking", json!([]), "needs tracking options"),
        (
            "/Budgets/Tracking/0/Name",
            json!(""),
            "needs a category name",
        ),
        ("/Budgets/BudgetLines", json!([]), "no budget lines"),
        (
            "/Budgets/BudgetLines/1/AccountID",
            json!("absent"),
            "not in the chart",
        ),
        (
            "/Budgets/BudgetLines/1/AccountID",
            json!("sales"),
            "lists account sales more than once",
        ),
        (
            "/Budgets/BudgetLines/1/BudgetBalances",
            json!([]),
            "none given",
        ),
        (
            "/Budgets/BudgetLines/1/BudgetBalances/0/Period",
            json!("2026-13"),
            "is not YYYY-MM",
        ),
        (
            "/Budgets/BudgetLines/1/BudgetBalances/0/Period",
            json!("2026-09"),
            "repeats period",
        ),
    ] {
        let mut data: Value = serde_json::from_str(BUDGET).unwrap();
        *data.pointer_mut(field).unwrap() = value;
        fs::write(&path, data.to_string()).unwrap();
        refusal(&args, reason);
    }
    for (invalid, reason) in [
        (
            BUDGET.replace("2026-09", "2026-10"),
            "missing periods between",
        ),
        ("{}".into(), "expected a Xero API response"),
        ("{".into(), "JSON"),
    ] {
        fs::write(&path, invalid).unwrap();
        refusal(&args, reason);
    }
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
fn xero_report_requires_unambiguous_layouts_and_complete_amounts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.csv");
    let file = path.to_str().unwrap();
    let report = ["xero-report", file];
    let tracking = ["xero-report", file, "--tracking-comparison"];
    refusal(&report, "Xero report not found");
    for (csv, reason) in [
        ("\n, \n", "no rows parsed"),
        ("Account,Amount\n", "no rows parsed"),
        ("Name,Amount\nSales,2\n", "expected columns"),
        ("Account,\nSales,2\n", "no period column"),
        (
            "Account,North,South\nSales,2,1\n",
            "unsupported report columns",
        ),
        ("Account,Amount,\nSales,2,\n", "unnamed Xero CSV columns"),
        (
            "Account,Amount,Amount\nSales,2,3\n",
            "duplicate Xero CSV columns",
        ),
        (
            "Account,Amount\nSales,1,000\n",
            "extra fields in Xero CSV row 2",
        ),
        ("Account,Amount\n,5\n", "missing account in Xero CSV row 2"),
        (
            "Account,Amount\nSales\n",
            "amount None is not a finite number",
        ),
        ("Account,Amount\nSales,NaN\n", "is not a finite number"),
        ("Account,2026\nTotal Tools Hire,7\n", "reads as a subtotal"),
    ] {
        fs::write(&path, csv).unwrap();
        refusal(&report, reason);
    }
    for (csv, reason) in [
        ("Account,Amount\nSales,2\n", "requires the standard P&L"),
        (
            "Balance Sheet\nAccount,North\nCash,2\n",
            "requires the standard P&L",
        ),
        (
            "Profit and Loss\nAccount,East,EAST\nSales,1,2\n",
            "ambiguous tracking columns",
        ),
        (
            "Profit and Loss\nAccount,East,Total\nSales,1,1\n",
            "ambiguous tracking columns",
        ),
        (
            "Profit and Loss\nAccount,East,West\nSales,1\n",
            "wrong number of columns",
        ),
        (
            "Profit and Loss\nAccount,East,West\nSales,,\n",
            "has no amounts",
        ),
    ] {
        fs::write(&path, csv).unwrap();
        refusal(&tracking, reason);
    }
    fs::write(&path, "Account,Amount\nSales,4\n").unwrap();
    assert_eq!(success(&report)["period"], "");
    fs::write(&path, "Account,2026,2025\nSales,4,8\n,,9\n").unwrap();
    assert_eq!(success(&report)["by_account"], json!({"Sales": 4.0}));
    fs::write(
        &path,
        "Profit and Loss\nAccount,East,West\nSales,4,8\n,,9\n",
    )
    .unwrap();
    refusal(&tracking, "missing account");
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
        "--balance-sheet-date=2026-09-30",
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
fn export_cash_inputs_keep_the_cutoff_and_original_month_end() {
    let dir = tempfile::tempdir().unwrap();
    let save = |file, text| write(dir.path(), file, text);
    let balance = save("balance.csv", "Code,Account,Amount\n090,Bank,5000\n");
    let aged = save(
        "open.csv",
        "Invoice,Customer,Issue date,Due date,Due\n007,A,2027-01-01,2027-01-04,90\n",
    );
    let invoices = save(
        "paid.csv",
        "invoice,customer,issued_on,due_on,amount\n001,A,2026-09-01,2026-09-30,100\n",
    );
    let receipts = save(
        "received.csv",
        "invoice,received_on,amount\n001,2026-10-10,60\n001,2027-01-01,40\n",
    );
    let payroll = save(
        "wages.yaml",
        "- name: Staff\n  net_wages: 100\n  super_guarantee: 0\n  cadence: monthly\n  first_payday: 2027-01-15\n",
    );
    let loans = dir.path().join("loans.yaml");
    let out = dir.path().join("derived.yaml");
    let args = [
        "cash13-from-export",
        "--window-start",
        "2027-01-01",
        "--bank-account",
        "090",
        "--balance-sheet-date",
        "2026-12-31",
        "--balance-sheet",
        balance.to_str().unwrap(),
        "--receivables",
        aged.to_str().unwrap(),
        "--paid-invoices",
        invoices.to_str().unwrap(),
        "--paid-receipts",
        receipts.to_str().unwrap(),
        "--payroll",
        payroll.to_str().unwrap(),
        "--loans",
        loans.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ];
    for invalid in [
        "null",
        "{}",
        "- name: Missing\n",
        "- [Plant, 10, quarterly, 2027-01-01, null]\n",
        "- name: Bad\n  amount: true\n  recurrence: monthly\n  first_payment_date: 2027-01-01\n",
    ] {
        fs::write(&loans, invalid).unwrap();
        let output = run(&args);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(!out.exists());
    }
    fs::write(
        &loans,
        "- name: Plant\n  amount: 25\n  recurrence: monthly\n  first_payment_date: 2026-12-31\n",
    )
    .unwrap();
    let result = success(&args);
    let data = &result["data"];
    let prediction = &data["receivables_prediction"];
    assert_eq!(prediction["excluded_future_clearances"], 1);
    assert_eq!(prediction["fallback_receipt_amount"], 90.0);
    assert_eq!(data["payroll"]["net_wages_total"], 300.0);
    assert_eq!(data["loans"], json!({"schedules":1,"count":3,"total":75.0}));
    let forecast = success(&["cash13", out.to_str().unwrap()]);
    assert_eq!(forecast["weekly"][12]["ending_cash"], 4715.0);
    let yaml = fs::read_to_string(out).unwrap();
    for day in ["2027-01-31", "2027-02-28", "2027-03-31"] {
        assert!(yaml.contains(&format!("Plant ({day})")));
    }
}

#[test]
fn export_separates_opening_withholding_and_bas_without_double_counting() {
    let dir = tempfile::tempdir().unwrap();
    let balance = write(
        dir.path(),
        "tax.csv",
        "Code,Account,Amount\n090,Bank,50000\n820,GST,-12600\n826,Withholding,-5000\n827,Nil,0\n828,Credit,300\n",
    );
    let file = dir.path().join("tax.yaml");
    let args = [
        "cash13-from-export",
        "--balance-sheet",
        balance.to_str().unwrap(),
        "--bank-account",
        "090",
        "--window-start",
        "2026-10-01",
        "--balance-sheet-date",
        "2026-09-30",
        "--out",
        file.to_str().unwrap(),
    ];
    for (extra, code) in [
        (vec!["--paygw-account", "826"], 1),
        (vec!["--bas-account", "Bank"], 1),
        (
            vec!["--paygw-account", "Bank", "--paygw-withholder", "medium"],
            1,
        ),
        (
            vec![
                "--bas-account",
                "GST",
                "--paygw-account",
                "820",
                "--paygw-withholder",
                "medium",
            ],
            1,
        ),
        (vec!["--bas-cycle", "monthly", "--deferred-bas-payer"], 1),
        (
            vec!["--bas-cycle", "monthly", "--lodgment-channel", "online"],
            1,
        ),
        (vec!["--december-agent-date"], 1),
        (
            vec![
                "--lodgment-channel",
                "agent",
                "--december-agent-date",
                "--bas-cycle",
                "quarterly",
            ],
            1,
        ),
        (vec!["--december-agent-date=false"], 2),
        (vec!["--paygw-withholder", "large"], 2),
        (vec!["--bas-cycle", "weekly"], 2),
        (vec!["--lodgment-channel", "unknown"], 2),
    ] {
        let output = run(&[args.as_slice(), &extra].concat());
        assert_eq!(output.status.code(), Some(code), "{extra:?}: {output:?}");
        assert!(!file.exists());
    }
    let result = success(
        &[
            args.as_slice(),
            &[
                "--bas-cycle=quarterly",
                "--lodgment-channel=original",
                "--bas-account",
                "GST",
                "--paygw-account=826",
                "--paygw-withholder",
                "small",
            ],
        ]
        .concat(),
    );
    let data = &result["data"];
    assert_eq!(data["bas"]["week"], 4);
    assert_eq!(
        data["paygw"],
        json!({"as_at":"2026-09-30","due_date":"2026-10-21","amount":5000.0,"week":3})
    );
    assert_eq!(data["disbursements"], json!({"count":2,"total":17600.0}));
    let cfg = fs::read_to_string(&file).unwrap();
    assert!(cfg.contains("no prior-period arrears"));
    assert!(cfg.contains("Opening PAYG withholding as at 2026-09-30 (due 2026-10-21)"));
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
        "--balance-sheet-date",
        "2026-09-30",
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
    let malformed = run(&[&args[..], &["--balance-sheet-date", "2026-09-31"]].concat());
    assert_eq!(malformed.status.code(), Some(2));
    assert!(malformed.stdout.is_empty() && !config.exists());
    let usage: Value = serde_json::from_slice(&malformed.stderr).unwrap();
    assert_eq!(
        usage["error"]["message"],
        "argument --balance-sheet-date: invalid fromisoformat value: '2026-09-31'"
    );
    invalid(
        &["--balance-sheet-date", "2026-09-29"],
        "needs balances as at 2026-09-30",
    );
    for (rows, message) in [
        (
            "As at 29 September 2026\nAccount,30 Sept 2026\nBank (090),10\n",
            "title says as at 2026-09-29",
        ),
        (
            "Account,30 Sept 2026\nBank (090),10\n,90\n",
            "missing account",
        ),
        ("Account,30 Sept 2026\nBank (090),1,000\n", "extra fields"),
    ] {
        fs::write(&balance, rows).unwrap();
        invalid(&[], message);
    }
    fs::write(&balance, "Account,30 Sept 2026\nBank (090),100\n").unwrap();
    assert_eq!(
        success(&["xero-report", balance.to_str().unwrap()])["period"],
        "30 Sept 2026"
    );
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

#[test]
fn xero_tb_v1_feeds_cash13_from_export_and_rejects_invalid_files() {
    let dir = tempfile::tempdir().unwrap();
    let hdr = "ReportDate,Tenant,Section,AccountID,AccountName,AccountCode,Debit,Credit,YTDDebit,YTDCredit\n";
    let valid = format!(
        "\u{feff}{hdr}\
         2026-06-30,Catherby Fisheries Pty Ltd,Assets,00000000-0000-0000-0000-000000000001,Business Bank Account,090,1200.0,0.0,15234.5,0.0\n\
         2026-06-30,Catherby Fisheries Pty Ltd,Liabilities,00000000-0000-0000-0000-000000000002,Trade Creditors,800,0.0,1200.0,0.0,15234.5\n\
         2026-06-30,Catherby Fisheries Pty Ltd,Revenue,00000000-0000-0000-0000-000000000003,Sales,200,0.0,500.0,0.0,5000.0\n\
         2026-06-30,Catherby Fisheries Pty Ltd,Expenses,00000000-0000-0000-0000-000000000004,Rent,400,500.0,0.0,5000.0,0.0\n\
         2026-06-30,Catherby Fisheries Pty Ltd,Equity,00000000-0000-0000-0000-000000000005,Suspense,,0.0,0.0,0.0,0.0\n"
    );
    let tb = write(dir.path(), "xero_tb_v1.csv", &valid);
    let rep = success(&["xero-report", tb.to_str().unwrap()]);
    assert_eq!(rep["period"], "30 Jun 2026");
    assert_eq!(
        rep["by_account"],
        json!({
            "Business Bank Account": 15234.5,
            "Trade Creditors": -15234.5,
            "Sales": 5000.0,
            "Rent": -5000.0,
            "Suspense": 0.0,
        })
    );

    let out = dir.path().join("derived.yaml");
    let derived = success(&[
        "cash13-from-export",
        "--balance-sheet",
        tb.to_str().unwrap(),
        "--balance-sheet-date",
        "2026-06-30",
        "--bank-account",
        "090",
        "--window-start",
        "2026-07-01",
        "--weeks=4",
        "--out",
        out.to_str().unwrap(),
    ]);
    assert_eq!(derived["data"]["opening_cash"], 15234.5);

    refusal(
        &["xero-report", tb.to_str().unwrap(), "--tracking-comparison"],
        "requires the standard P&L",
    );

    let huge = "9".repeat(310);
    let bad_path = dir.path().join("bad_tb.csv");
    let bad_file = bad_path.to_str().unwrap();
    for (csv, reason) in [
        (
            "Tenant,ReportDate,Section,AccountID,AccountName,AccountCode,Debit,Credit,YTDDebit,YTDCredit\nDemo,2026-06-30,Assets,id-1,Bank,090,0,0,0,0\n".to_string(),
            "exact column order",
        ),
        (hdr.to_string(), "no rows parsed"),
        (format!("{hdr}2026-06-30,Demo,Assets,id-1,Bank,090,0,0,0,0,extra\n"), "extra fields"),
        (format!("{hdr}2026-06-30,Demo,Assets,id-1,Bank\n"), "invalid xero-tb-csv.v1 Debit"),
        (format!("{hdr}2026-06-30,,Assets,id-1,Bank,090,0,0,0,0\n"), "missing xero-tb-csv.v1 Tenant"),
        (format!("{hdr}20260630,Demo,Assets,id-1,Bank,090,0,0,0,0\n"), "invalid xero-tb-csv.v1 ReportDate"),
        (format!("{hdr}2026-02-30,Demo,Assets,id-1,Bank,090,0,0,0,0\n"), "invalid xero-tb-csv.v1 ReportDate"),
        (format!("{hdr}2026-06-30,Demo,Prepaid Expenses,id-1,Prepaid,120,0,0,0,0\n"), "unrecognised xero-tb-csv.v1 Section"),
        (
            format!("{hdr}2026-06-30,Demo,Assets,id-1,Bank,090,0,0,10,0\n2026-07-31,Demo,Liabilities,id-2,AP,800,0,0,0,10\n"),
            "multiple ReportDate",
        ),
        (
            format!("{hdr}2026-06-30,Demo,Assets,id-1,Bank,090,0,0,10,0\n2026-06-30,Other,Liabilities,id-2,AP,800,0,0,0,10\n"),
            "multiple Tenant",
        ),
        (
            format!("{hdr}2026-06-30,Demo,Assets,id-1,Bank,090,0,0,10,0\n2026-06-30,Demo,Liabilities,id-1,AP,800,0,0,0,10\n"),
            "duplicate AccountID",
        ),
        (format!("{hdr}2026-06-30,Demo,Assets,id-1,Bank,090,-0.00,0,0,0\n"), "invalid xero-tb-csv.v1 Debit"),
        (format!("{hdr}2026-06-30,Demo,Assets,id-1,Bank,090,(-10.00),0,0,0\n"), "invalid xero-tb-csv.v1 Debit"),
        (format!("{hdr}2026-06-30,Demo,Assets,id-1,Bank,090,(0.00),0,0,0\n"), "invalid xero-tb-csv.v1 Debit"),
        (format!("{hdr}2026-06-30,Demo,Assets,id-1,Bank,090,$10.00,0,0,0\n"), "invalid xero-tb-csv.v1 Debit"),
        (format!("{hdr}2026-06-30,Demo,Assets,id-1,Bank,090,1e2,0,0,0\n"), "invalid xero-tb-csv.v1 Debit"),
        (format!("{hdr}2026-06-30,Demo,Assets,id-1,Bank,090,0,0,{huge},0\n"), "non-finite xero-tb-csv.v1 balance"),
        (
            format!("{hdr}2026-06-30,Demo,Assets,id-1,Bank,090,10,0,10,0\n2026-06-30,Demo,Liabilities,id-2,AP,800,0,9.99,0,10\n"),
            "movement Debit and Credit totals do not balance",
        ),
        (
            format!("{hdr}2026-06-30,Demo,Assets,id-1,Bank,090,10,0,10,0\n2026-06-30,Demo,Liabilities,id-2,AP,800,0,10,0,9.99\n"),
            "YTD Debit and Credit totals do not balance",
        ),
    ] {
        fs::write(&bad_path, csv).unwrap();
        refusal(&["xero-report", bad_file], reason);
    }
}
