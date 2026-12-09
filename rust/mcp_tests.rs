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
    assert_eq!(output[3]["result"]["tools"][0]["name"], "cash13_workbook");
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
