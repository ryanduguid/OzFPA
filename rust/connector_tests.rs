use std::{fs, path::Path};

use au_fpa_pack::{AccountColumns, CompanyWorkspace, ConnectorScaffold};

use super::{
    run,
    workspace_contract_tests::{FIXTURE, scaffold as scaffold_args, source},
};
use serde_json::{Value, json};

fn scaffold(fixture: &Path) -> ConnectorScaffold<'_> {
    ConnectorScaffold {
        name: "ledger",
        source_id: "ledger",
        description: "Monthly ledger",
        auth_method: "none",
        fixture,
        columns: AccountColumns::default(),
        overwrite: false,
    }
}

#[test]
fn connector_discovery_distinguishes_missing_bundles_from_unrelated_files() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join(".fpa")).unwrap();
    let workspace = CompanyWorkspace::open(root.path()).unwrap().unwrap();
    assert!(workspace.connectors().unwrap().is_empty());
    assert!(
        workspace
            .validate_connector("ledger")
            .unwrap_err()
            .contains("bundle not found")
    );
    assert!(
        workspace
            .validate_connector("Ledger")
            .unwrap_err()
            .contains("lowercase")
    );
    let folder = root.path().join("connectors/generated");
    fs::create_dir_all(folder.join(".staging")).unwrap();
    fs::write(folder.join("notes.md"), "keep").unwrap();
    assert!(workspace.connectors().unwrap().is_empty());
    fs::create_dir(folder.join("ledger")).unwrap();
    assert!(
        workspace
            .connectors()
            .unwrap_err()
            .contains("manifest not found")
    );
    assert_eq!(fs::read_to_string(folder.join("notes.md")).unwrap(), "keep");
}

#[test]
fn connector_scaffold_refuses_invalid_inputs_before_installation() {
    let root = tempfile::tempdir().unwrap();
    source(root.path().to_str().unwrap());
    let workspace = CompanyWorkspace::open(root.path()).unwrap().unwrap();
    let missing = root.path().join("missing.csv");
    let non_csv = root.path().join("export.txt");
    let directory = root.path().join("folder.csv");
    let bad = root.path().join("bad.csv");
    fs::write(&non_csv, "unrelated").unwrap();
    fs::create_dir(&directory).unwrap();
    fs::write(&bad, [0xff]).unwrap();
    for (options, message) in [
        (
            ConnectorScaffold {
                source_id: "absent",
                ..scaffold(&missing)
            },
            "not registered",
        ),
        (scaffold(&missing), "fixture not found"),
        (scaffold(&non_csv), "requires a CSV"),
        (scaffold(&directory), "not a regular file"),
        (scaffold(&bad), "utf-8"),
    ] {
        let err = workspace.scaffold_connector(options).unwrap_err();
        assert!(err.contains(message), "{err}");
    }
    assert!(workspace.connectors().unwrap().is_empty());
    assert_eq!(fs::read(&bad).unwrap(), [0xff]);
}

#[test]
fn connector_overwrite_preserves_the_last_reconciled_fixture_on_failure() {
    let root = tempfile::tempdir().unwrap();
    source(root.path().to_str().unwrap());
    let workspace = CompanyWorkspace::open(root.path()).unwrap().unwrap();
    let csv = root.path().join("actuals.csv");
    let saved = workspace.scaffold_connector(scaffold(&csv)).unwrap();
    assert_eq!(workspace.status().unwrap().connectors, ["ledger"]);
    let previous = fs::read(&csv).unwrap();
    let manifest = saved.bundle_path.join("connector.yaml");
    let original = fs::read(&manifest).unwrap();
    for (rows, why) in [
        ("Revenue,10\nRevenue,15\n", "duplicate"),
        ("Unknown,3\n", "unmapped"),
        ("", "at least one mapped total"),
    ] {
        fs::write(&csv, format!("Account,Amount\n{rows}")).unwrap();
        let err = workspace
            .scaffold_connector(ConnectorScaffold {
                overwrite: true,
                ..scaffold(&csv)
            })
            .unwrap_err();
        assert!(err.contains(why), "{err}");
        assert_eq!(fs::read(&manifest).unwrap(), original);
        assert_eq!(
            fs::read(saved.bundle_path.join("fixtures/source.csv")).unwrap(),
            previous
        );
        assert!(workspace.validate_connector("ledger").unwrap().passed);
    }
}

#[test]
fn connector_overwrite_refuses_a_regular_file_at_the_destination() {
    let root = tempfile::tempdir().unwrap();
    source(root.path().to_str().unwrap());
    let workspace = CompanyWorkspace::open(root.path()).unwrap().unwrap();
    let csv = root.path().join("actuals.csv");
    let occupied = root.path().join("connectors/generated/ledger");
    fs::create_dir_all(occupied.parent().unwrap()).unwrap();
    fs::write(&occupied, "unrelated").unwrap();
    let err = workspace
        .scaffold_connector(ConnectorScaffold {
            overwrite: true,
            ..scaffold(&csv)
        })
        .unwrap_err();
    assert!(err.contains("not a directory"), "{err}");
    assert_eq!(fs::read_to_string(&occupied).unwrap(), "unrelated");
}

fn invalid_manifest_fields() -> [(&'static str, Value, &'static str); 7] {
    [
        ("description", json!(" "), "must not be empty"),
        (
            "source_amount_column",
            json!("Account"),
            "columns must differ",
        ),
        (
            "auth_method",
            json!("unknown"),
            "invalid connector authentication method",
        ),
        ("schema_version", json!(1), "expected a version 2"),
        (
            "fixture_path",
            json!("fixtures/drive:name.csv"),
            "path must be portable",
        ),
        (
            "expected_totals",
            json!({}),
            "expected totals need non-empty names",
        ),
        ("name", json!("wrong-name"), "contains manifest for"),
    ]
}

#[test]
fn connector_reads_refuse_malformed_saved_manifests_without_writes() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    source(root);
    assert!(run(&scaffold_args(root)).status.success());
    let workspace = CompanyWorkspace::open(company.path()).unwrap().unwrap();
    let bundle = company.path().join("connectors/generated/ledger");
    let manifest = bundle.join("connector.yaml");
    let valid = serde_json::to_value(&workspace.connectors().unwrap()[0]).unwrap();
    for (field, value, diagnostic) in invalid_manifest_fields() {
        let mut invalid = valid.clone();
        invalid[field] = value;
        let saved = serde_json::to_vec(&invalid).unwrap();
        fs::write(&manifest, &saved).unwrap();
        for refusal in [
            workspace.connectors().unwrap_err(),
            workspace.validate_connector("ledger").unwrap_err(),
        ] {
            assert!(refusal.contains(diagnostic), "{field}: {refusal}");
        }
        assert_eq!(fs::read(&manifest).unwrap(), saved);
        assert_eq!(
            fs::read(bundle.join("fixtures/source.csv")).unwrap(),
            FIXTURE
        );
    }
    fs::rename(&manifest, bundle.join("invalid-connector.yaml")).unwrap();
    assert!(
        workspace
            .connectors()
            .unwrap_err()
            .contains("manifest not found")
    );
}
