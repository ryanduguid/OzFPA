use std::{
    ffi::OsString,
    fs,
    path::Path,
    process::{Command, Output, Stdio},
};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_au-fpa-pack")
}

fn run_args<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    Command::new(bin())
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn non_utf8_os(suffix: &str) -> OsString {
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
fn mcp_serve_cli_covers_default_root_help_tilde_and_missing_folder() {
    let help = run_args(["mcp-serve", "--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("Usage: au-fpa-pack mcp-serve"));

    let extra = run_args(["mcp-serve", "a", "b"]);
    assert_eq!(extra.status.code(), Some(2));

    // Default root "." with closed stdin exits cleanly with 0.
    let default_root = run_args(["mcp-serve"]);
    assert!(default_root.status.success());

    // Tilde path to non-existent folder hits ~ expansion and invalid_folder JSON error.
    let missing_tilde = run_args(["mcp-serve", "~/ozfpa-nonexistent-mcp-root-404"]);
    assert_eq!(missing_tilde.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing_tilde.stdout).contains("invalid_folder"));
}

#[test]
fn cash13_export_cli_covers_help_abbreviations_and_usage_errors() {
    let help = run_args(["cash13-from-export", "--help"]);
    assert!(
        help.status.success()
            && String::from_utf8_lossy(&help.stdout).contains("cash13-from-export")
    );

    for (args, expected) in [
        (vec!["cash13-from-export", "--ba"], "ambiguous option"),
        (
            vec!["cash13-from-export", "--no-such-flag"],
            "unrecognized arguments",
        ),
        (
            vec!["cash13-from-export", "--wind"],
            "expected one argument",
        ),
        (
            vec!["cash13-from-export", "--", "r1", "r2"],
            "unrecognized arguments",
        ),
        (vec!["cash13-from-export", "."], "required"),
    ] {
        let out = run_args(args);
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains(expected));
    }

    let bad_utf8: Vec<OsString> = vec![
        "cash13-from-export".into(),
        "--window-start".into(),
        non_utf8_os(""),
    ];
    let non_utf8 = run_args(bad_utf8);
    assert_eq!(non_utf8.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&non_utf8.stderr).contains("UTF-8"));
}

#[test]
fn cash13_export_cli_covers_missing_and_invalid_root_handling() {
    let dir = tempfile::tempdir().unwrap();
    let bs = dir.path().join("bs.csv");
    fs::write(&bs, "Code,Account,Amount\n100,Bank,1000\n").unwrap();
    let run_root = |root: &Path, out: &Path| {
        run_args([
            "cash13-from-export",
            root.to_str().unwrap(),
            "--balance-sheet",
            bs.to_str().unwrap(),
            "--balance-sheet-date",
            "2026-06-30",
            "--bank-account",
            "100",
            "--window-start",
            "2026-07-01",
            "--out",
            out.to_str().unwrap(),
        ])
    };
    assert!(
        run_root(
            &dir.path().join("absent_root"),
            &dir.path().join("out.yaml")
        )
        .status
        .success()
    );
    let err_root = run_root(&bs.join("sub"), &dir.path().join("out2.yaml"));
    #[cfg(unix)]
    assert_eq!(err_root.status.code(), Some(2));
    #[cfg(windows)]
    assert!(err_root.status.success());
}

#[test]
fn research_and_xero_files_cli_cover_help_usage_and_missing_workspace() {
    let dir = tempfile::tempdir().unwrap();
    assert!(run_args(["research-objective", "--help"]).status.success());
    assert_eq!(run_args(["research-objective"]).status.code(), Some(2));
    assert_eq!(
        run_args(["research-objective", dir.path().to_str().unwrap()])
            .status
            .code(),
        Some(2)
    );

    // Initialize workspace to test bad subcommand args & bad --overwrite flag
    assert!(
        run_args(["init", dir.path().to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(
        run_args([
            "research-epoch-record",
            dir.path().to_str().unwrap(),
            "e.yaml",
            "--bogus",
        ])
        .status
        .code(),
        Some(2)
    );
    assert_eq!(
        run_args(["research-epoch-list", dir.path().to_str().unwrap(), "extra"])
            .status
            .code(),
        Some(2)
    );

    assert_eq!(run_args(["xero-report"]).status.code(), Some(2));
    assert!(run_args(["xero-budget", "--help"]).status.success());
    assert_eq!(run_args(["xero-budget", "only_one"]).status.code(), Some(2));
    assert_eq!(run_args(["xero-reimport"]).status.code(), Some(2));
}

#[test]
fn workspace_cli_covers_tilde_parent_and_unfiltered_lists() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    assert_eq!(
        run_args(["inspect-data", "~/ozfpa-nonexistent-inspect-404"])
            .status
            .code(),
        Some(1)
    );
    let missing_up = dir.path().join("absent").join("..").join("missing_leaf");
    assert_eq!(
        run_args(["inspect-data", missing_up.to_str().unwrap()])
            .status
            .code(),
        Some(1)
    );
    let file_root = dir.path().join("not_a_dir");
    fs::write(&file_root, "x").unwrap();
    assert_eq!(
        run_args(["init", file_root.to_str().unwrap()])
            .status
            .code(),
        Some(1)
    );
    assert!(run_args(["init", root]).status.success());
    assert!(run_args(["entrypoint-list", root]).status.success());
    assert!(run_args(["source-list", root]).status.success());
}

#[test]
fn registry_cli_covers_validation_errors() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    assert!(run_args(["init", root]).status.success());
    let specs = [
        "source-register --source-id BAD! --kind local_file --location a.csv --entity Acme --currency AUD --extraction-method csv",
        "mapping-register --source-id BAD! --source-value Sales --target revenue",
        "correction-record --slug c1 --type parametric --target dso --date 2026-07-01 --override-value 30",
        "correction-record --slug c2 --type parametric --target dso --date 2026-07-01 --override-path working_capital.dso_days",
    ];
    for spec in specs {
        let mut parts = spec.split_whitespace();
        let mut args = vec![parts.next().unwrap(), root];
        args.extend(parts);
        assert_eq!(run_args(args).status.code(), Some(1), "{spec}");
    }
}

#[test]
fn registry_cli_covers_corrupt_workspace_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    assert!(run_args(["init", root]).status.success());

    let fpa = dir.path().join(".fpa");
    fs::write(fpa.join("intake.md"), "---\nnot: [valid\n---\n").unwrap();
    assert_eq!(run_args(["intake-next", root]).status.code(), Some(1));
    fs::create_dir_all(fpa.join("models")).unwrap();
    fs::write(fpa.join("models/entrypoints.yaml"), "not: [valid").unwrap();
    assert_eq!(run_args(["entrypoint-list", root]).status.code(), Some(1));
    fs::create_dir_all(fpa.join("sources")).unwrap();
    fs::write(fpa.join("sources/registry.yaml"), "not: [valid").unwrap();
    assert_eq!(
        run_args(["reconcile-source", root, "--source-id", "s1"])
            .status
            .code(),
        Some(1)
    );
    let bad_conn = dir.path().join("connectors/generated/bad-conn");
    fs::create_dir_all(&bad_conn).unwrap();
    fs::write(bad_conn.join("connector.yaml"), "not: [valid").unwrap();
    assert_eq!(run_args(["connector-list", root]).status.code(), Some(1));
}

#[cfg(unix)]
#[test]
fn registry_cli_covers_unix_symlink_and_unreadable_profile_errors() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    assert!(run_args(["init", root]).status.success());
    let fpa = dir.path().join(".fpa");
    let _ = fs::remove_dir_all(fpa.join("decisions"));
    symlink(Path::new("/tmp"), fpa.join("decisions")).unwrap();
    assert_eq!(run_args(["status", root]).status.code(), Some(1));
    let profile = fpa.join("business-profile.md");
    fs::set_permissions(&profile, fs::Permissions::from_mode(0o000)).unwrap();
    let cp = run_args(["context-pack", root, "--task", "cash"]);
    fs::set_permissions(&profile, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(cp.status.code(), Some(1));
    let sym_ws = tempfile::tempdir().unwrap();
    symlink(dir.path(), sym_ws.path().join(".fpa")).unwrap();
    assert_eq!(
        run_args(["status", sym_ws.path().to_str().unwrap()])
            .status
            .code(),
        Some(1)
    );
}
