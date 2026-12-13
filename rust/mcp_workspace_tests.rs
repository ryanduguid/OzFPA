use super::*;
use std::{fs, io::Write};

#[test]
fn unsuccessful_workbook_publication_removes_the_new_config() {
    let root = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(root.path()).unwrap();
    let layout = root.path().join("workbook.xlsx");
    fs::create_dir(&layout).unwrap();
    let marker = layout.join("existing");
    fs::write(&marker, "keep").unwrap();
    let workbook = workspace.stage(Path::new("workbook.xlsx")).unwrap();
    workbook.open().unwrap().write_all(b"workbook").unwrap();
    let config = workspace.stage(Path::new("cash.yaml")).unwrap();
    config
        .open()
        .unwrap()
        .write_all(b"opening_cash: 10\n")
        .unwrap();

    assert!(config.install_new(|| workbook.replace()).is_err());
    assert!(!root.path().join("cash.yaml").exists());
    assert_eq!(fs::read_to_string(marker).unwrap(), "keep");
    drop(config);
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn windows_absolute_aliases_match_the_open_directory() {
    let root = tempfile::tempdir().unwrap();
    let named = root.path().join("FinanceWorkspace");
    fs::create_dir(&named).unwrap();
    let workspace = Workspace::open(&named).unwrap();
    let alternate = root.path().join("FINANCEWORKSPACE");
    let expected = alternate.is_dir().then(|| PathBuf::from("forecast.yaml"));
    assert_eq!(
        workspace.absolute_within(&alternate.join("forecast.yaml")),
        expected
    );
}

fn payload(workspace: &Workspace, name: &str, text: &[u8]) -> Staged {
    let file = workspace.stage(Path::new(name)).unwrap();
    file.open().unwrap().write_all(text).unwrap();
    file
}

#[test]
fn failed_pair_restores_the_previous_epoch_without_replacing_the_registry() {
    let root = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(root.path()).unwrap();
    let epoch = "trial.epoch.yaml";
    let prior = b"epoch_id: trial\r\nstatus: proposed\r\n";
    fs::write(root.path().join(epoch), prior).unwrap();
    let registry = root.path().join("registry.yaml");
    fs::write(&registry, b"existing registry").unwrap();
    {
        let backup =
            crate::workspace_storage::stage_previous(workspace.directory(), epoch).unwrap();
        let replacement = payload(&workspace, epoch, b"status: promoted\n");
        let next = payload(&workspace, "registry.yaml", b"new registry");
        let error = replacement
            .publish_pair(Some(backup), &next, false, root.path(), root.path())
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    }
    assert_eq!(fs::read(root.path().join(epoch)).unwrap(), prior);
    assert_eq!(fs::read(registry).unwrap(), b"existing registry");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
}

#[test]
fn failed_pair_removes_only_the_new_document() {
    let root = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(root.path()).unwrap();
    let proposal = root.path().join("proposal.md");
    fs::write(&proposal, b"keep").unwrap();
    {
        let profile = payload(&workspace, "business.md", b"first");
        let next = payload(&workspace, "proposal.md", b"second");
        profile
            .publish_pair(None, &next, false, root.path(), root.path())
            .unwrap_err();
    }
    assert!(!root.path().join("business.md").exists());
    assert_eq!(fs::read(proposal).unwrap(), b"keep");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn workbook_rollback_preserves_a_concurrent_replacement_and_reports_both_errors() {
    let root = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(root.path()).unwrap();
    let path = root.path().join("cash.yaml");
    let config = payload(&workspace, "cash.yaml", b"first");
    let error = config
        .install_new(|| {
            fs::rename(&path, root.path().join("old.yaml"))?;
            fs::write(&path, b"second")?;
            Err(io::Error::other("workbook unavailable"))
        })
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("workbook unavailable") && error.contains("output changed"),
        "{error}"
    );
    assert_eq!(fs::read(path).unwrap(), b"second");
}

#[test]
fn workbook_rollback_accepts_an_already_removed_config() {
    let root = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(root.path()).unwrap();
    let path = root.path().join("cash.yaml");
    let config = payload(&workspace, "cash.yaml", b"first");
    let error = config
        .install_new(|| {
            fs::remove_file(&path)?;
            Err(io::Error::other("workbook unavailable"))
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "workbook unavailable");
    assert!(!path.exists());
}

#[test]
fn directories_are_not_input_files_or_output_names() {
    let root = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(root.path()).unwrap();
    let nested = Path::new("folder");
    fs::create_dir(root.path().join(nested)).unwrap();
    assert!(workspace.read(nested).is_err());
    assert!(workspace.stage(Path::new("")).is_err());
    assert!(workspace.stage(Path::new(".")).is_err());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}
