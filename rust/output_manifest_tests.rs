use std::{fs, path::Path};

use au_fpa_pack::{verify_output_manifest, write_output_manifest};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::run;

const MANIFEST: &str = "manifest.json";
const FORMAT: &str = "ozfpa-output-manifest/1";

fn checked(folder: &Path, expected_status: i32) -> Vec<String> {
    let name = folder.to_str().unwrap();
    let output = run(&["manifest-verify", name]);
    assert_eq!(output.status.code(), Some(expected_status), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["folder"], name);
    serde_json::from_value(reply["problems"].clone()).unwrap()
}

pub(super) fn checksum(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            use std::fmt::Write as _;
            write!(hex, "{byte:02x}").unwrap();
            hex
        })
}

#[test]
fn output_manifest_streams_crlf_pairs_and_publishes_the_python_shape() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    fs::create_dir(folder.join("detail")).unwrap();
    let path = "detail/résumé 🚀.TXT";
    let mut original = vec![b'x'; 64 * 1024 - 1];
    let mut normalised = original.clone();
    original.extend_from_slice(b"\r\nlone\rbyte\r\r\nfinal\r");
    normalised.extend_from_slice(b"\nlone\rbyte\r\nfinal\r");
    fs::write(folder.join(path), &original).unwrap();
    fs::write(folder.join("workbook.xlsx"), &original).unwrap();
    fs::write(folder.join("exempt.xlsx"), b"rebuilt locally").unwrap();
    let output = run(&[
        "manifest-write",
        folder.to_str().unwrap(),
        "--unhashed",
        "later.xlsx",
        "--unhashed",
        "exempt.xlsx",
        "--unhashed",
        "exempt.xlsx",
    ]);
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    let text = fs::read_to_string(folder.join(MANIFEST)).unwrap();
    assert_eq!(receipt, serde_json::from_str::<Value>(&text).unwrap());
    assert!(text.contains(r#"r\u00e9sum\u00e9 \ud83d\ude80.TXT"#));
    assert_eq!(receipt["unhashed"], json!(["exempt.xlsx", "later.xlsx"]));
    assert_eq!(receipt["format"], FORMAT);
    assert_eq!(
        receipt["files"],
        json!({path: checksum(&normalised), "workbook.xlsx": checksum(&original)})
    );
    assert_eq!(fs::read(folder.join(path)).unwrap(), original);
    let mut equivalent = vec![b'x'; 64 * 1024 - 1];
    equivalent.extend_from_slice(b"\nlone\rbyte\r\r\nfinal\r");
    fs::write(folder.join(path), equivalent).unwrap();
    fs::remove_file(folder.join("exempt.xlsx")).unwrap();
    assert!(checked(folder, 0).is_empty());
    fs::write(folder.join("workbook.xlsx"), normalised).unwrap();
    assert_eq!(checked(folder, 1), ["changed: workbook.xlsx"]);
}

#[test]
fn output_manifest_reports_drift_in_order_without_opening_listed_paths() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("outputs");
    fs::create_dir_all(folder.join("detail")).unwrap();
    fs::write(folder.join("a.csv"), "header\n").unwrap();
    fs::write(folder.join("detail/levers.csv"), "A,1\n").unwrap();
    fs::write(temp.path().join("outside.txt"), "fabricated outside data").unwrap();
    let manifest = write_output_manifest(&folder, &[]).unwrap();
    let mut map = serde_json::to_value(manifest).unwrap();
    map["files"]["../outside.txt"] = json!(checksum(b"fabricated outside data"));
    let saved = serde_json::to_string(&map).unwrap();
    fs::write(folder.join(MANIFEST), &saved).unwrap();
    fs::write(folder.join("a.csv"), "other header\n").unwrap();
    fs::remove_file(folder.join("detail/levers.csv")).unwrap();
    fs::write(folder.join("extra.txt"), "extra").unwrap();
    assert_eq!(
        checked(&folder, 1),
        [
            "missing: ../outside.txt",
            "missing: detail/levers.csv",
            "changed: a.csv",
            "extra: extra.txt",
        ]
    );
    assert_eq!(fs::read_to_string(folder.join(MANIFEST)).unwrap(), saved);
    assert_eq!(
        fs::read_to_string(temp.path().join("outside.txt")).unwrap(),
        "fabricated outside data"
    );
}

#[test]
fn output_manifest_reuses_identical_bytes_and_replaces_changed_or_corrupt_output() {
    use same_file::Handle;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("totals.csv");
    let manifest = root.join(MANIFEST);
    fs::write(&source, b"total\r\n120\r\n").unwrap();
    let original = write_output_manifest(root, &[]).unwrap();
    let original_file = Handle::from_path(&manifest).unwrap();
    let original_bytes = fs::read(&manifest).unwrap();

    fs::write(&source, b"total\n120\n").unwrap();
    let repeated = write_output_manifest(root, &[]).unwrap();
    assert_eq!(original.files, repeated.files);
    assert_eq!(Handle::from_path(&manifest).unwrap(), original_file);
    assert_eq!(fs::read(&manifest).unwrap(), original_bytes);

    fs::write(&source, b"total\n121\n").unwrap();
    let updated = write_output_manifest(root, &[]).unwrap();
    let changed_bytes = fs::read(&manifest).unwrap();
    assert_ne!(updated.files, original.files);
    assert_ne!(changed_bytes, original_bytes);
    assert_ne!(Handle::from_path(&manifest).unwrap(), original_file);
    assert!(verify_output_manifest(root).unwrap().is_empty());

    let changed_file = Handle::from_path(&manifest).unwrap();
    fs::write(&manifest, vec![0xff; changed_bytes.len()]).unwrap();
    write_output_manifest(root, &[]).unwrap();
    assert_ne!(Handle::from_path(&manifest).unwrap(), changed_file);
    assert_eq!(fs::read(&manifest).unwrap(), changed_bytes);
}

#[test]
fn output_manifest_checks_usage() {
    let temp = tempfile::tempdir().unwrap();
    let name = temp.path().to_str().unwrap();
    for args in [
        &["manifest-write"][..],
        &["manifest-verify", name, "--unhashed", "x"][..],
        &["manifest-write", name, "--unhashed"][..],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(str::from_utf8(&output.stderr).unwrap().contains("Usage:"));
    }
    assert!(run(&["manifest-verify", "--help"]).status.success());
    assert!(run(&["manifest-write", "-h"]).status.success());
}

#[test]
fn output_manifest_preserves_the_previous_manifest_during_a_write() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    let manifest = folder.join(MANIFEST);
    assert_eq!(checked(folder, 1), ["missing: manifest.json"]);
    assert_eq!(
        checked(&folder.join("missing"), 1),
        ["missing: manifest.json"]
    );
    assert!(!manifest.exists());
    for bad in [
        "{broken",
        r#"{"format":"other","files":{},"unhashed":[]}"#,
        r#"{"format":"ozfpa-output-manifest/1","files":[],"unhashed":[]}"#,
        r#"{"format":"ozfpa-output-manifest/1","files":{},"unhashed":[null]}"#,
    ] {
        fs::write(&manifest, bad).unwrap();
        assert_eq!(
            checked(folder, 1),
            ["manifest.json: not a ozfpa-output-manifest/1 manifest"]
        );
    }
    let old = fs::read(&manifest).unwrap();
    let staging = folder.join(".fpa-mcp-00000000000000000000000000000000");
    fs::create_dir(&staging).unwrap();
    fs::write(staging.join("output"), "partial").unwrap();
    let error = write_output_manifest(
        folder,
        &[staging.file_name().unwrap().to_str().unwrap().into()],
    )
    .unwrap_err();
    assert!(error.contains("an output write is still staged"), "{error}");
    assert_eq!(fs::read(&manifest).unwrap(), old);
    fs::remove_file(staging.join("output")).unwrap();
    fs::remove_dir(staging).unwrap();
    write_output_manifest(folder, &[]).unwrap();
    assert!(verify_output_manifest(folder).unwrap().is_empty());
}

#[test]
fn output_manifest_exclusions_apply_only_to_files_and_preserve_manifest_case() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    fs::create_dir(folder.join("detail")).unwrap();
    fs::write(folder.join("detail/source.txt"), "evidence").unwrap();
    let upper = folder.join("MANIFEST.JSON");
    fs::write(&upper, "literal source").unwrap();
    let skip = ["detail".into()];
    if folder.join(MANIFEST).exists() {
        let error = write_output_manifest(folder, &skip).unwrap_err();
        assert!(
            error.contains("filename must be spelled manifest.json"),
            "{error}"
        );
        assert!(verify_output_manifest(folder).is_err());
        assert_eq!(fs::read_to_string(upper).unwrap(), "literal source");
    } else {
        let manifest = write_output_manifest(folder, &skip).unwrap();
        assert_eq!(
            manifest
                .files
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["MANIFEST.JSON", "detail/source.txt"]
        );
        assert!(checked(folder, 0).is_empty());
    }
}

#[cfg(unix)]
#[test]
fn output_manifest_refuses_linked_files_and_destinations() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("outputs");
    fs::create_dir(&folder).unwrap();
    let manifest = folder.join(MANIFEST);
    let outside = temp.path().join("elsewhere.txt");
    fs::write(&outside, "fabricated").unwrap();
    write_output_manifest(&folder, &["alias.txt".into()]).unwrap();
    let original = fs::read(&manifest).unwrap();
    let alias = folder.join("alias.txt");
    symlink(&outside, &alias).unwrap();
    for error in [
        write_output_manifest(&folder, &["alias.txt".into()]).unwrap_err(),
        verify_output_manifest(&folder).unwrap_err(),
    ] {
        assert!(error.contains("symlinks"), "{error}");
    }
    assert_eq!(fs::read(&manifest).unwrap(), original);
    fs::remove_file(alias).unwrap();
    fs::remove_file(&manifest).unwrap();
    symlink(&outside, &manifest).unwrap();
    assert!(write_output_manifest(&folder, &[]).is_err());
    assert!(verify_output_manifest(&folder).is_err());
    assert_eq!(fs::read_to_string(outside).unwrap(), "fabricated");
}
