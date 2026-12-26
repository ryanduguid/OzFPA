use std::{
    fs, io,
    path::{Path, PathBuf},
};

use cap_std::{ambient_authority, fs::Dir};
use jiff::Timestamp;
use same_file::Handle;
use serde_json::value::RawValue;

use crate::{
    McpServer, cash13,
    coverage_core_tests::non_utf8_os,
    mcp::Fields,
    mcp_tools,
    mcp_workspace::{self, Workspace},
    workbook_output,
};

#[test]
fn mcp_server_covers_oversized_newline_limits_modern_ping_and_missing_args() {
    let dir = tempfile::tempdir().unwrap();
    let server = McpServer::open(dir.path()).unwrap();

    // Oversized line ending with '\n' skips skip_until branch (mcp.rs line 132)
    let mut big = vec![b' '; 8 * 1024 * 1024];
    big.push(b'\n');
    let mut out = Vec::new();
    server.serve(big.as_slice(), &mut out).unwrap();
    assert!(String::from_utf8_lossy(&out).contains("-32700"));

    // json_limits failures: depth > 1000, integer digits > 4300, non-finite float (lines 157, 320, 338, 341)
    let deep = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"ping","params":{{"a":{}{}}}}}"#,
        "[".repeat(1005),
        "]".repeat(1005)
    );
    let huge_int = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"ping","params":{{"a":1{}}}}}"#,
        "0".repeat(4305)
    );
    let inf_float = r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"a":1e9999}}"#;
    for req in [deep.as_str(), huge_int.as_str(), inf_float] {
        let mut resp = Vec::new();
        server
            .serve(format!("{req}\n").as_bytes(), &mut resp)
            .unwrap();
        assert!(String::from_utf8_lossy(&resp).contains("-32700"), "{req}");
    }

    // Modern protocol ping (version == MODERN, method != discover/tools/list -> line 253)
    let modern_ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}"#;
    let mut resp = Vec::new();
    server
        .serve(format!("{modern_ping}\n").as_bytes(), &mut resp)
        .unwrap();
    assert!(String::from_utf8_lossy(&resp).contains("resultType"));

    // tools/call with no arguments field (line 269)
    let no_args =
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"variance_summary"}}"#;
    let mut resp2 = Vec::new();
    server
        .serve(format!("{no_args}\n").as_bytes(), &mut resp2)
        .unwrap();
    assert!(String::from_utf8_lossy(&resp2).contains("isError"));
}

#[test]
fn mcp_tools_covers_unknown_tool_large_int_and_non_utf8_summary() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::open(dir.path()).unwrap();
    assert!(mcp_tools::run(&ws, "no_such_tool", &Fields::new()).is_err());

    let big = RawValue::from_string(format!("1{}", "0".repeat(350))).unwrap();
    let mut args = Fields::new();
    args.insert("tolerance".into(), &big);
    assert!(
        mcp_tools::run(&ws, "variance_summary", &args)
            .unwrap_err()
            .contains("int too large")
    );

    let fc = cash13("opening_cash: 10\nweeks: 1\n", None).unwrap();
    let cfg = crate::load_cash13_config("opening_cash: 10\nweeks: 1\n").unwrap();
    let bad_out = PathBuf::from(non_utf8_os(".xlsx"));
    assert!(
        mcp_tools::workbook_summary(
            &bad_out,
            &fc,
            &mcp_tools::Source::Saved(Box::new(cfg)),
            false
        )
        .is_err()
    );
}

#[test]
fn mcp_tools_covers_workbook_error_paths() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::open(dir.path()).unwrap();
    fs::write(dir.path().join("blocker"), "x").unwrap();
    fs::write(dir.path().join("ok.yaml"), "opening_cash: 10\nweeks: 1\n").unwrap();
    fs::write(
        dir.path().join("bs.csv"),
        "Code,Account,Amount\n100,Bank,1000\n",
    )
    .unwrap();

    let call = |json_args: &str| {
        let fields: Fields<'_> = serde_json::from_str(json_args).unwrap();
        mcp_tools::run(&ws, "cash13_workbook", &fields)
    };
    for req in [
        r#"{"config":"ok.yaml","out":"o.xlsx","scenarios":""}"#,
        r#"{"config":"missing.yaml","out":"o.xlsx"}"#,
        r#"{"config":"ok.yaml","out":"o.xlsx","scenarios":"missing.yaml"}"#,
        r#"{"config":"ok.yaml","out":"blocker/o.xlsx"}"#,
        r#"{"config":"blocker/c.yaml","out":"o.xlsx","export":{"balance_sheet":"bs.csv","balance_sheet_date":"2026-06-30","bank_accounts":["100"],"window_start":"2026-07-01"}}"#,
    ] {
        assert!(call(req).is_err(), "{req}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let ro_sub = dir.path().join("ro_cfg");
        fs::create_dir(&ro_sub).unwrap();
        fs::set_permissions(&ro_sub, fs::Permissions::from_mode(0o500)).unwrap();
        let res = call(
            r#"{"config":"ro_cfg/c.yaml","out":"o.xlsx","export":{"balance_sheet":"bs.csv","balance_sheet_date":"2026-06-30","bank_accounts":["100"],"window_start":"2026-07-01"}}"#,
        );
        fs::set_permissions(&ro_sub, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(res.is_err());
    }
}

#[test]
fn workbook_output_covers_offset_limits_and_component_edges() {
    assert!(workbook_output::date_with_offset(Timestamp::MAX, 3600).is_err());
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain.txt");
    fs::write(&plain, "x").unwrap();

    assert!(
        workbook_output::destination_with_limit(&plain.join("a").join("out.xlsx"), 40).is_err()
    );
    assert!(workbook_output::destination_with_limit(&dir.path().join("new.xlsx"), 0).is_err());
    #[cfg(unix)]
    {
        assert!(workbook_output::destination_with_limit(&plain.join("out.xlsx"), 40).is_err());
        assert!(
            workbook_output::destination_with_limit(Path::new("/nonexistent-ozfpa-dir/.."), 40)
                .is_err()
        );
        assert!(
            workbook_output::destination_with_missing_parents(&plain.join("out.xlsx")).is_err()
        );
        assert!(workbook_output::existing_output(&plain.join("out.xlsx"), &[]).is_err());
    }
    let mut links = 40;
    let resolved = workbook_output::resolve_components(
        dir.path().to_path_buf(),
        Path::new("./sub/../out.xlsx"),
        &mut links,
    )
    .unwrap();
    assert!(resolved.ends_with("out.xlsx"));
}

#[test]
fn mcp_workspace_covers_path_staging_and_rollback_edges() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain.txt");
    fs::write(&plain, "x").unwrap();
    let ws = Workspace::open(dir.path()).unwrap();
    assert!(ws.linked_metadata(Path::new("")).unwrap().is_dir());
    assert!(ws.linked_metadata(Path::new("/abs")).is_err());
    assert!(ws.path(None, "x").is_err());
    let abs_raw = RawValue::from_string("\"/abs\"".into()).unwrap();
    assert!(ws.path(Some(&abs_raw), "x").is_err());
    fs::create_dir(dir.path().join("sub")).unwrap();
    for raw_json in ["\"sub/../ok.txt\"", "\"missing/../ok.txt\""] {
        let raw = RawValue::from_string(raw_json.into()).unwrap();
        assert_eq!(ws.path(Some(&raw), "x").unwrap(), PathBuf::from("ok.txt"));
    }
    let under_file = RawValue::from_string("\"plain.txt/child\"".into()).unwrap();
    assert!(ws.path(Some(&under_file), "x").is_err());
    assert!(ws.exists(Path::new("plain.txt/child")).is_err());
    drop(ws.stage(Path::new("nested/out.txt")).unwrap());

    let cap_dir = Dir::open_ambient_dir(dir.path(), ambient_authority()).unwrap();
    assert!(mcp_workspace::open_staged_dir(&cap_dir, "missing_stage").is_err());

    let a_path = dir.path().join("a.txt");
    let b_path = dir.path().join("b.txt");
    fs::write(&a_path, "original").unwrap();
    fs::write(&b_path, "other").unwrap();
    let other_handle = Handle::from_path(&b_path).unwrap();
    let st_a = ws.stage(Path::new("a.txt")).unwrap();
    let st_backup = ws.stage(Path::new("a.txt")).unwrap();
    assert!(
        st_a.rollback_pair(Some(st_backup), &other_handle, io::Error::other("f"))
            .to_string()
            .contains("Could not restore")
    );
    assert!(
        st_a.rollback_pair(None, &other_handle, io::Error::other("f"))
            .to_string()
            .contains("Could not remove")
    );
}

#[cfg(unix)]
#[test]
fn workbook_output_covers_unix_dangling_symlink_and_limit_edges() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("plain.txt"), "x").unwrap();
    let dangling = dir.path().join("dangling.xlsx");
    symlink("target.xlsx", &dangling).unwrap();
    assert!(
        workbook_output::destination_with_limit(&dangling, 40)
            .unwrap()
            .ends_with("target.xlsx")
    );
    let mut zero = 0;
    assert!(
        workbook_output::resolve_components(
            dir.path().to_path_buf(),
            Path::new("dangling.xlsx"),
            &mut zero
        )
        .is_err()
    );
    let mut many = 40;
    assert!(
        workbook_output::resolve_components(
            dir.path().to_path_buf(),
            Path::new("plain.txt/x"),
            &mut many
        )
        .is_err()
    );
}

#[cfg(unix)]
#[test]
fn mcp_workspace_covers_unix_symlink_loop_and_locked_stage() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("plain.txt"), "x").unwrap();
    let ws = Workspace::open(dir.path()).unwrap();

    let canon_root = dir.path().canonicalize().unwrap();
    symlink(canon_root.join("plain.txt"), dir.path().join("abs_in")).unwrap();
    let abs_in = RawValue::from_string("\"abs_in\"".into()).unwrap();
    assert_eq!(
        ws.path(Some(&abs_in), "x").unwrap(),
        PathBuf::from("plain.txt")
    );

    symlink("loop_b", dir.path().join("loop_a")).unwrap();
    symlink("loop_a", dir.path().join("loop_b")).unwrap();
    let loop_raw = RawValue::from_string("\"loop_a\"".into()).unwrap();
    assert!(
        ws.path(Some(&loop_raw), "x")
            .unwrap_err()
            .contains("too many symbolic links")
    );

    let locked = dir.path().join("locked_p");
    fs::create_dir(&locked).unwrap();
    let st_locked = ws.stage(Path::new("locked_p/f.txt")).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let bad_parent = RawValue::from_string("\"locked_p/sub/../x\"".into()).unwrap();
    let r1 = ws.path(Some(&bad_parent), "x");
    let r2 = st_locked.check_inputs(&[]);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(r1.is_err() && r2.is_err());
}
