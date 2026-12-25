use std::{
    fs,
    io::Write,
    path::Path,
    process::{Child, Command, Stdio},
};

use serde_json::{Value, json};

fn start(folder: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
        .arg("mcp-serve")
        .arg(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn send(mut child: Child, input: &[u8]) -> Child {
    child.stdin.take().unwrap().write_all(input).unwrap();
    child
}

fn server(folder: &Path, input: &[u8]) -> Child {
    send(start(folder), input)
}

fn replies(child: Child) -> Vec<Value> {
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success() && result.stderr.is_empty(),
        "{result:?}"
    );
    assert!(!result.stdout.contains(&b'\r'));
    result
        .stdout
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect()
}

#[test]
fn protocol_errors_preserve_valid_ids_and_the_server_continues() {
    let dir = tempfile::tempdir().unwrap();
    let input = br#"
{
[]
{"jsonrpc":"2.0","id":"a"}
{"id":2,"method":"ping"}
{"jsonrpc":"2.0","id":true,"method":"ping"}
{"jsonrpc":"2.0","id":4,"method":"ping","params":[]}
{"jsonrpc":"2.0","id":5,"method":"missing"}
{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"missing"}}
{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"variance_summary","arguments":[]}}
{"jsonrpc":"2.0","id":8,"method":"tools/call"}
{"jsonrpc":"2.0","id":9,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":{"bad":[true,false,null,3,"x"]}}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":"ready","method":"ping"}
"#;
    let result = replies(server(dir.path(), input));
    let errors = [
        (Value::Null, -32700),
        (Value::Null, -32600),
        (json!("a"), -32600),
        (json!(2), -32600),
        (Value::Null, -32600),
        (json!(4), -32602),
        (json!(5), -32601),
        (json!(6), -32602),
        (json!(7), -32602),
        (json!(8), -32602),
        (json!(9), -32022),
    ];
    assert_eq!(result.len(), errors.len() + 1);
    for (reply, (id, code)) in result.iter().zip(errors) {
        assert_eq!(reply.get("id"), Some(&id), "{reply}");
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }
    assert_eq!(
        result[10]["error"]["data"]["requested"],
        "{'bad': [True, False, None, 3, 'x']}"
    );
    assert_eq!(
        result[11],
        json!({"jsonrpc":"2.0","id":"ready","result":{}})
    );
}

fn tool(server: &au_fpa_pack::McpServer, name: &str, arguments: Value) -> Value {
    let mut input = serde_json::to_vec(&json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    }))
    .unwrap();
    input.push(b'\n');
    let mut output = Vec::new();
    server.serve(input.as_slice(), &mut output).unwrap();
    serde_json::from_slice::<Value>(&output).unwrap()["result"].take()
}

fn tool_error(result: Value, reason: &str) {
    assert_eq!(result["isError"], true, "{result}");
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(reason),
        "{result}"
    );
    assert!(result.get("structuredContent").is_none());
}

#[test]
fn variance_tool_requires_numeric_lines_and_nonnegative_tolerance() {
    let dir = tempfile::tempdir().unwrap();
    let server = au_fpa_pack::McpServer::open(dir.path()).unwrap();
    let variance = |args| tool(&server, "variance_summary", args);
    for (args, reason) in [
        (json!({"model":[]}), "model must be an object"),
        (
            json!({"model":{"Sales":"9"}}),
            "model line 'Sales' must be a number",
        ),
        (
            json!({"model":{}, "actual":{"Cost":true}}),
            "actual line 'Cost' must be a number",
        ),
        (
            json!({"tolerance":-0.1}),
            "tolerance must be a finite number",
        ),
        (
            json!({"tolerance":"0.1"}),
            "tolerance must be a finite number",
        ),
    ] {
        tool_error(variance(args), reason);
    }
    let report = variance(json!({"model":{"Sales":10}, "actual":{"Sales":9}, "tolerance":0.2}));
    assert_eq!(
        report["structuredContent"]["lines"][0]["line"], "Sales",
        "{report}"
    );
}

#[test]
fn workbook_tool_checks_exports_and_destinations_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let saved =
        "opening_cash: 100\nweeks: 3\nreceipts: [{name: Sales, start_week: 1, amount: 50}]\n";
    fs::write(folder.join("saved.yaml"), saved).unwrap();
    let server = au_fpa_pack::McpServer::open(folder).unwrap();
    let workbook = |args| tool(&server, "cash13_workbook", args);
    for (args, reason) in [
        (
            json!({"config":"saved.yaml","out":"book.txt"}),
            "out must name an .xlsx file",
        ),
        (
            json!({"config":"book.xlsx","out":"book.xlsx"}),
            "overwrite the configuration",
        ),
        (
            json!({"config":"saved.yaml","out":"book.xlsx","scenarios":"book.xlsx"}),
            "overwrite the scenarios",
        ),
        (
            json!({"config":"saved.yaml","out":"book.xlsx","export":{}}),
            "config already exists",
        ),
        (
            json!({"config":"cash.txt","out":"book.xlsx","export":{}}),
            "must be written to a .yaml",
        ),
        (
            json!({"config":"cash.yaml","out":"book.xlsx","export":{"z":1,"a":2}}),
            "unknown keys: ['a', 'z']",
        ),
    ] {
        tool_error(workbook(args), reason);
    }
    let export = |extra: Value| {
        let mut input = json!({"window_start":"2026-10-01", "balance_sheet":"balance.csv","bank_accounts":["090"]});
        input
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        workbook(json!({"config":"cash.yaml","out":"book.xlsx","export":input}))
    };
    for (overrides, reason) in [
        (json!({"weeks":true}), "weeks must be a whole number"),
        (
            json!({"bank_accounts":[]}),
            "export.bank_accounts must be a list",
        ),
        (
            json!({"bas_accounts":[1]}),
            "export.bas_accounts must be a list",
        ),
        (
            json!({"paygw_accounts": [""]}),
            "export.paygw_accounts must be a list",
        ),
        (json!({"bas_cycle": "annual"}), "export.bas_cycle"),
        (
            json!({"lodgment_channel": "paper"}),
            "export.lodgment_channel",
        ),
        (
            json!({"december_agent_date": 1}),
            "export.december_agent_date",
        ),
        (
            json!({"deferred_bas_payer": "false"}),
            "export.deferred_bas_payer",
        ),
        (json!({"paygw_withholder": true}), "export.paygw_withholder"),
        (json!({"paygw_withholder": null}), "export.paygw_withholder"),
        (json!({"paygw_withholder": "large"}), "large withholders"),
        (
            json!({"balance_sheet":"book.xlsx"}),
            "overwrite an export file",
        ),
        (
            json!({"receivables":"book.xlsx"}),
            "overwrite an export file",
        ),
        (json!({"payables":"book.xlsx"}), "overwrite an export file"),
    ] {
        tool_error(export(overrides), reason);
    }
    assert_eq!(
        fs::read_to_string(folder.join("saved.yaml")).unwrap(),
        saved
    );
    assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
    fs::write(
        folder.join("scenarios.yaml"),
        include_str!("scenarios.yaml"),
    )
    .unwrap();
    let result =
        workbook(json!({"config":"saved.yaml","scenarios":"scenarios.yaml","out":"book.xlsx"}));
    let data = &result["structuredContent"];
    assert_eq!(data["closing_cash"], 150.0, "{result}");
    assert_eq!(data["scenarios"].as_array().unwrap().len(), 2);
    let book = folder.join("book.xlsx");
    assert!(book.is_file());

    fs::write(&book, b"an unrelated workbook").unwrap();
    let refusal = "book.xlsx already exists; pass overwrite: true to replace it";
    for (args, reason) in [
        (json!({"config":"saved.yaml","out":"book.xlsx"}), refusal),
        (
            json!({"config":"saved.yaml","out":"book.xlsx","overwrite":false}),
            refusal,
        ),
        (
            json!({"config":"saved.yaml","out":"book.xlsx","overwrite":"yes"}),
            "overwrite must be a boolean",
        ),
    ] {
        tool_error(workbook(args), reason);
        assert_eq!(fs::read(&book).unwrap(), b"an unrelated workbook");
    }
    let replaced = workbook(json!({"config":"saved.yaml","out":"book.xlsx","overwrite":true}));
    assert_eq!(
        replaced["structuredContent"]["closing_cash"], 150.0,
        "{replaced}"
    );
    assert!(fs::read(&book).unwrap().starts_with(b"PK"));
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        let before = fs::read(&book).unwrap();
        let entries = || fs::read_dir(folder).unwrap().count();
        let count = entries();
        // Share reading and writing but not deletion, as Excel does.
        let open = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&book)
            .unwrap();
        tool_error(
            workbook(json!({"config":"saved.yaml","out":"book.xlsx","overwrite":true})),
            "book.xlsx: Access is denied. (os error 5) If the file is open in Excel or another program, close it and try again.",
        );
        drop(open);
        let writable = fs::metadata(&book).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&book, read_only).unwrap();
        let refused = workbook(json!({"config":"saved.yaml","out":"book.xlsx","overwrite":true}));
        fs::set_permissions(&book, writable).unwrap();
        assert_eq!(refused["isError"], true, "{refused}");
        assert_eq!(
            refused["content"][0]["text"],
            "book.xlsx: Access is denied. (os error 5)"
        );
        assert_eq!(fs::read(&book).unwrap(), before);
        assert_eq!(entries(), count);
    }

    fs::write(
        folder.join("noted.yaml"),
        "opening_cash: 1\nnotes: [Check super]\n",
    )
    .unwrap();
    let noted = workbook(json!({"config":"noted.yaml","out":"noted.xlsx"}));
    assert_eq!(noted["structuredContent"]["notes"], json!(["Check super"]));
}

#[test]
fn mcp_cli_recovers_and_preserves_the_actuals_order() {
    let dir = tempfile::tempdir().unwrap();
    let payload = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":"discover","method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}
{"jsonrpc":"2.0","id":3,"method":"tools/list"}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"variance_summary","arguments":{"model":{"a":10,"z":5},"actual":{"z":4,"a":9}}}}
"#;
    let input = [b"{\"bad\":\"\xff\"}\n".as_slice(), payload].concat();
    let output = replies(server(dir.path(), &input));
    assert_eq!(output.len(), 5);
    assert_eq!(output[0]["error"]["code"], -32700);
    assert_eq!(output[1]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(output[2]["result"]["resultType"], "complete");
    let listed = &output[3]["result"]["tools"][0];
    assert_eq!(listed["name"], "cash13_workbook");
    assert_eq!(listed["annotations"]["destructiveHint"], true);
    let summary = &output[4]["result"]["structuredContent"];
    assert_eq!(summary["lines"][0]["line"], "z");
    assert_eq!(summary["largest_variance_line"], "z");
    assert_eq!(
        serde_json::from_str::<Value>(output[4]["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap(),
        *summary,
    );
}

#[test]
fn mcp_cli_protects_source_identities() {
    let dir = tempfile::tempdir().unwrap();
    let yaml = b"opening_cash: 10\n";
    let source = dir.path().join("source.yaml");
    let alias = dir.path().join("output.xlsx");
    fs::write(&source, yaml).unwrap();
    fs::hard_link(&source, &alias).unwrap();
    let input = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"cash13_workbook","arguments":{"config":"source.yaml","out":"output.xlsx"}}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"cash13_workbook","arguments":{"config":"source.yaml","out":"source.yaml/../other.xlsx"}}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"cash13_workbook","arguments":{"config":"source.yaml","out":"other.xlsx","scenarois":"scenarios.yaml"}}}
"#;
    let output = replies(server(dir.path(), input));
    assert_eq!(output[0]["result"]["isError"], true);
    assert!(
        output[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("overwrite the configuration")
    );
    assert_eq!(fs::read(source).unwrap(), yaml);
    assert_eq!(fs::read(alias).unwrap(), yaml);
    assert_eq!(output[1]["result"]["isError"], true);
    assert_eq!(output[2]["result"]["isError"], true);
    assert!(
        output[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("scenarois")
    );
    assert!(!dir.path().join("other.xlsx").exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn mcp_refuses_invalid_opening_dates_before_creating_either_output() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("balance.csv"),
        "Code,Account,Amount\n090,Bank,30\n",
    )
    .unwrap();
    let mut requests = Vec::new();
    for (id, day) in [Value::Null, json!("2026-09-31"), json!("2026-09-29")]
        .into_iter()
        .enumerate()
    {
        serde_json::to_writer(
            &mut requests,
            &json!({
                "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": {"name": "cash13_workbook", "arguments": {
                    "config": "cash.yaml", "out": "cash.xlsx", "export": {
                        "balance_sheet": "balance.csv", "bank_accounts": ["090"],
                        "window_start": "2026-10-01", "balance_sheet_date": day,
                    },
                }},
            }),
        )
        .unwrap();
        requests.push(b'\n');
    }
    let output = replies(server(dir.path(), &requests));
    assert_eq!(output.len(), 3);
    for (reply, reason) in output.iter().zip([
        "export.balance_sheet_date must be a YYYY-MM-DD date",
        "export.balance_sheet_date must be a YYYY-MM-DD date",
        "needs balances as at 2026-09-30",
    ]) {
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert!(
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(reason),
            "{reply}"
        );
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    let request = br#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"cash13_workbook","arguments":{"config":"cash.yaml","out":"cash.xlsx","export":{"balance_sheet":"balance.csv","bank_accounts":["090"],"window_start":"2026-10-01"}}}}
"#;
    let response = || replies(server(dir.path(), request)).remove(0);
    let missing = response();
    assert_eq!(missing["result"]["isError"], true);
    assert!(
        missing["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("give balance_sheet_date")
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    fs::write(
        dir.path().join("balance.csv"),
        "As at 30 September 2026\nAccount,30 Sept 2026\nBank (090),30\n",
    )
    .unwrap();
    let result = response();
    assert_eq!(
        result["result"]["structuredContent"]["derived"]["assumptions"][0],
        "Opening cash is the balance sheet total of 090 as at 2026-09-30 (the date the export prints), the day before window_start.",
        "{result}"
    );
    assert!(dir.path().join("cash.yaml").is_file());
    assert!(dir.path().join("cash.xlsx").is_file());
}

#[test]
fn workbook_cash_inputs_share_the_export_and_protect_history() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| dir.path().join(name);
    fs::write(file("bank.csv"), "Code,Account,Amount\n090,Bank,500\n").unwrap();
    fs::write(
        file("open.csv"),
        "Customer,Invoice,Invoice date,Due date,Due\nA,open,2026-09-01,2026-10-04,40\n",
    )
    .unwrap();
    let mut invoices = String::from("invoice,customer,issued_on,due_on,amount\n");
    let mut receipts = String::from("invoice,received_on,amount\n");
    for i in 1..=6 {
        invoices.push_str(&format!("I{i},A,2026-08-01,2026-08-31,50\n"));
        receipts.push_str(&format!("I{i},2026-09-{:02},50\n", i * 2));
    }
    fs::write(file("issued.csv"), &invoices).unwrap();
    fs::write(file("received.csv"), &receipts).unwrap();
    let call_to = |config: &str, change: Value| {
        let mut export = json!({
            "balance_sheet":"bank.csv","bank_accounts":["090"],"window_start":"2026-10-01",
            "balance_sheet_date":"2026-09-30","receivables":"open.csv","paid_invoices":"issued.csv",
            "paid_receipts":"received.csv","paygw_withholder":"medium",
            "payroll":[{"name":"Staff","net_wages":30,"super_guarantee":0,"payg_withholding":5,
                "cadence":"weekly","first_payday":"2026-10-02","end_date":"2026-10-09"}],
            "loans":[{"name":"Plant","amount":10,"first_payment_date":"2026-10-01","recurrence":"quarterly"}]
        });
        export
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let request = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
            "name":"cash13_workbook","arguments":{"config":config,"out":"cash.xlsx","export":export}}});
        replies(server(dir.path(), format!("{request}\n").as_bytes())).remove(0)
    };
    let call = |change| call_to("cash.yaml", change);
    for invalid in [
        json!({"loans":"loans.yaml"}),
        json!({"loans":[["Plant",10,"quarterly","2026-10-01",null]]}),
        json!({"loans":[{"name":"Plant","amount":10,"first_payment_date":"2026-10-01","recurrence":{"monthly":null}}]}),
        json!({"payroll":[{"name":"Staff","net_wages":30,"super_guarantee":0,
            "cadence":{"weekly":null},"first_payday":"2026-10-02"}]}),
        json!({"payroll":[{"name":"Staff","net_wages":30,"super_guarantee":1,
            "cadence":"weekly","first_payday":"2026-10-02","payday_super_kind":{"usual":null}}]}),
        json!({"bas_cycle":{"quarterly":null}}),
        json!({"lodgment_channel":{"original":null}}),
        json!({"paygw_withholder":{"medium":null}}),
        json!({"payroll":[["Team",100,0,0,"weekly","2026-10-01",null,0,"usual"]]}),
        json!({"payroll":null}),
        json!({"payroll":{}}),
        json!({"paid_invoices":"../elsewhere.csv"}),
        json!({"paid_receipts":"cash.xlsx"}),
    ] {
        let response = call(invalid);
        assert_eq!(response["result"]["isError"], true, "{response}");
        assert!(!file("cash.yaml").exists() && !file("cash.xlsx").exists());
    }
    fs::hard_link(file("received.csv"), file("cash.xlsx")).unwrap();
    let refusal = call(json!({}));
    assert_eq!(refusal["result"]["isError"], true, "{refusal}");
    assert_eq!(fs::read_to_string(file("received.csv")).unwrap(), receipts);
    assert!(!file("cash.yaml").exists());
    fs::remove_file(file("cash.xlsx")).unwrap();
    fs::write(file("cash.xlsx"), "an unrelated workbook").unwrap();
    let entries = || fs::read_dir(dir.path()).unwrap().count();
    let before = entries();
    let refusal = call_to("new/cash.yaml", json!({}));
    assert_eq!(
        refusal["result"]["content"][0]["text"],
        "cash.xlsx already exists; pass overwrite: true to replace it",
        "{refusal}"
    );
    assert_eq!(
        fs::read(file("cash.xlsx")).unwrap(),
        b"an unrelated workbook"
    );
    assert_eq!(entries(), before, "a refusal leaves no config folder");
    fs::remove_file(file("cash.xlsx")).unwrap();
    let response = call(json!({}));
    let result = &response["result"]["structuredContent"]["derived"];
    assert_eq!(
        result["payroll"]["payg_withholding_total"], 10.0,
        "{response}"
    );
    assert_eq!(result["payroll"]["events"], 4);
    assert_eq!(result["loans"]["count"], 1);
    assert_eq!(result["disbursements"], json!({"count":4,"total":80.0}));
    assert_eq!(
        result["receivables_prediction"]["customer_predicted_count"],
        1
    );
    let yaml = fs::read_to_string(file("cash.yaml")).unwrap();
    assert!(yaml.contains("6 days late") && yaml.contains("start_week: 2"));
    assert!(file("cash.xlsx").is_file());
}

#[test]
fn workbook_exports_share_the_monthly_tax_rules_and_reject_account_aliases() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("balance.csv"),
        "Code,Account,Amount\n090,Bank,4000\n820,GST,-1000\n826,Withholding,-250\n",
    )
    .unwrap();
    let call = |bas: &str, paygw: &str| {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
        "name":"cash13_workbook","arguments":{"config":"cash.yaml","out":"cash.xlsx","export":{
            "balance_sheet":"balance.csv","bank_accounts":["090"],"window_start":"2027-01-01",
            "balance_sheet_date":"2026-12-31","bas_accounts":[bas],"bas_cycle":"monthly",
            "lodgment_channel":"agent","december_agent_date":true,
            "paygw_accounts":[paygw],"paygw_withholder":"medium"
        }}}});
        replies(server(dir.path(), format!("{request}\n").as_bytes())).remove(0)
    };
    for (bas, paygw, why) in [
        ("820", "GST", "both bas_accounts and paygw_accounts"),
        ("Bank", "826", "both bank_accounts and bas_accounts"),
        ("820", "Bank", "both bank_accounts and paygw_accounts"),
    ] {
        let bad = call(bas, paygw);
        assert_eq!(bad["result"]["isError"], true);
        assert!(
            bad["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(why)
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    let result = call("820", "Withholding");
    let derived = &result["result"]["structuredContent"]["derived"];
    assert_eq!(derived["bas"]["period_end"], "2026-12-31", "{result}");
    assert_eq!(derived["bas"]["due_date"], "2027-02-22");
    assert_eq!(derived["paygw"]["week"], 8);
    assert_eq!(derived["disbursements"]["total"], 1250.0);
    assert!(dir.path().join("cash.xlsx").is_file());
    let text = fs::read_to_string(dir.path().join("cash.yaml")).unwrap();
    assert!(text.contains("December agent due date 2027-02-22"));
}

#[test]
fn workbook_exports_report_aged_tie_out_gaps_in_notes() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("balance.csv"),
        "Code,Account,Amount\n090,Bank,4000\n610,Debtors,1000\n800,Creditors,-400\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("ar.csv"),
        "Customer,Invoice,Due Date,Due\nA,1,2027-01-05,1000\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("ap.csv"),
        "Supplier,Bill,Due Date,Due\nC,3,2027-01-05,650\n",
    )
    .unwrap();
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
    "name":"cash13_workbook","arguments":{"config":"cash.yaml","out":"cash.xlsx","export":{
        "balance_sheet":"balance.csv","bank_accounts":["090"],"window_start":"2027-01-01",
        "balance_sheet_date":"2026-12-31","receivables":"ar.csv","payables":"ap.csv",
        "receivables_accounts":["610"],"payables_accounts":["800"]
    }}}});
    let reply = replies(server(dir.path(), format!("{request}\n").as_bytes())).remove(0);
    let content = &reply["result"]["structuredContent"];
    let gap = "The aged payables total 650.00, but the balance of 800 as at 2026-12-31 is 400.00. \
               The listing is 250.00 higher: find the difference before relying on the forecast.";
    assert_eq!(content["notes"][0], gap, "{reply}");
    let assumptions = content["derived"]["assumptions"].as_array().unwrap();
    assert!(assumptions.iter().any(|entry| {
        entry == "The aged receivables total 1000.00, which agrees with the balance of 610 as at 2026-12-31."
    }));
}

#[test]
fn mcp_cli_publishes_one_complete_config_when_processes_compete() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("balance.csv"),
        "Code,Account,Amount\n090,Bank,30\n",
    )
    .unwrap();
    let request = |book: &str, weeks: usize| {
        let mut input = serde_json::to_vec(&json!({
            "jsonrpc": "2.0", "id": weeks, "method": "tools/call",
            "params": {"name": "cash13_workbook", "arguments": {
                "config": "cash.yaml", "out": book, "export": {
                    "balance_sheet": "balance.csv", "bank_accounts": ["090"],
                    "window_start": "2026-10-01", "weeks": weeks,
                    "balance_sheet_date": "2026-09-30",
                },
            }},
        }))
        .unwrap();
        input.push(b'\n');
        input
    };
    let first = start(dir.path());
    let second = start(dir.path());
    let first = send(first, &request("first.xlsx", 3));
    let second = send(second, &request("second.xlsx", 5));
    let first = replies(first).remove(0);
    let second = replies(second).remove(0);
    let first_ok = !first["result"]["isError"].as_bool().unwrap_or(false);
    let second_ok = !second["result"]["isError"].as_bool().unwrap_or(false);
    assert_ne!(first_ok, second_ok, "{first}\n{second}");
    assert_eq!(dir.path().join("first.xlsx").is_file(), first_ok);
    assert_eq!(dir.path().join("second.xlsx").is_file(), second_ok);
    let config = fs::read_to_string(dir.path().join("cash.yaml")).unwrap();
    assert_eq!(
        au_fpa_pack::cash13(&config, None).unwrap().weekly.len(),
        if first_ok { 3 } else { 5 }
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
}

#[cfg(unix)]
#[test]
fn overwriting_a_workbook_keeps_a_mode_that_refuses_reading() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("saved.yaml"), "opening_cash: 100\n").unwrap();
    let book = dir.path().join("book.xlsx");
    let server = au_fpa_pack::McpServer::open(dir.path()).unwrap();
    for mode in [0o200, 0o000] {
        fs::write(&book, b"previous workbook").unwrap();
        fs::set_permissions(&book, fs::Permissions::from_mode(mode)).unwrap();
        let args = json!({"config":"saved.yaml","out":"book.xlsx","overwrite":true});
        let result = tool(&server, "cash13_workbook", args);
        assert!(result.get("structuredContent").is_some(), "{result}");
        let kept = fs::metadata(&book).unwrap().permissions().mode();
        assert_eq!(kept & 0o777, mode);
        fs::set_permissions(&book, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(fs::read(&book).unwrap().starts_with(b"PK"));
    }
}

/// Call the workbook tool and check that `name` was created in the workspace folder itself.
///
/// The folder has a permission that Windows passes to files created directly in it, but not to files in its
/// subfolders. A hard link keeps the permissions of the file staged in a subfolder, so it lacks this one.
#[cfg(windows)]
fn assert_created_without_a_hard_link(args: Value, name: &str) {
    const GUESTS: &str = "*S-1-5-32-546";
    let dir = tempfile::tempdir().unwrap();
    let icacls = |path: &Path, args: &[&str]| {
        let result = Command::new("icacls")
            .arg(path)
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        String::from_utf8_lossy(&result.stdout).into_owned()
    };
    icacls(dir.path(), &["/grant", &format!("{GUESTS}:(OI)(NP)(R)")]);
    fs::write(dir.path().join("saved.yaml"), "opening_cash: 100\n").unwrap();
    fs::write(
        dir.path().join("balance.csv"),
        "Account,30 Sep 2026\nCash,100\n",
    )
    .unwrap();
    let server = au_fpa_pack::McpServer::open(dir.path()).unwrap();
    let result = tool(&server, "cash13_workbook", args);
    assert!(result.get("structuredContent").is_some(), "{result}");
    // The listing names the file only when it holds the permission.
    let listed = icacls(&dir.path().join(name), &["/findsid", GUESTS]);
    assert!(listed.contains(name), "{name} is a hard link: {listed}");
}

#[cfg(windows)]
#[test]
fn a_new_workbook_is_not_a_hard_link() {
    assert_created_without_a_hard_link(
        json!({"config":"saved.yaml","out":"book.xlsx"}),
        "book.xlsx",
    );
}

#[cfg(windows)]
#[test]
fn a_new_config_is_not_a_hard_link() {
    assert_created_without_a_hard_link(
        json!({"config":"cash.yaml","out":"cash.xlsx","export":{
            "balance_sheet":"balance.csv","balance_sheet_date":"2026-09-30",
            "bank_accounts":["Cash"],"window_start":"2026-10-01"}}),
        "cash.yaml",
    );
}
