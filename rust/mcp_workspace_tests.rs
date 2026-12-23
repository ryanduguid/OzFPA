use super::*;
use std::{fs, io::Write};

#[cfg(windows)]
#[test]
fn windows_inspection_never_substitutes_a_neighbouring_directory() {
    use crate::{CompanyWorkspace, inspect_data_files, write_output_manifest};
    use std::num::NonZeroUsize;

    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let ordinary = base.join("Daily");
    fs::create_dir(&ordinary).unwrap();
    fs::write(ordinary.join("ordinary.csv"), "keep").unwrap();
    for name in ["Daily.", "Daily "] {
        let exact = base.join(name);
        fs::create_dir(&exact).unwrap();
        fs::write(exact.join("selected.csv"), "selected").unwrap();
        let error = inspect_data_files(&exact, NonZeroUsize::MIN).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(write_output_manifest(&exact, &[]).is_err());
        assert!(CompanyWorkspace::initialize(&exact, "Example").is_err());
        for folder in [&ordinary, &exact] {
            assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
        }
        let result = inspect_data_files(&base, NonZeroUsize::new(5).unwrap()).unwrap();
        assert_eq!(result.file_count, 1);
        assert_eq!(result.files[0].path, "Daily/ordinary.csv");
        assert!(write_output_manifest(&base, &[]).is_err());
        assert!(!base.join("manifest.json").exists());
        assert_eq!(fs::read(exact.join("selected.csv")).unwrap(), b"selected");
        fs::remove_dir_all(&exact).unwrap();
    }
    assert_eq!(fs::read(ordinary.join("ordinary.csv")).unwrap(), b"keep");
}

#[cfg(windows)]
#[test]
fn windows_refusal_leaves_missing_parents_untouched() {
    use crate::{CompanyWorkspace, MemoryIndex, save_memory_index};

    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let parent = base.join("missing");
    let index = MemoryIndex::default();
    let ordinary = temp.path().join("missing").join("Daily.");
    assert!(CompanyWorkspace::initialize(&ordinary, "Example").is_err());
    assert!(!parent.exists());
    for name in ["Daily.", "Daily ", "NUL", "nul.txt", "LPT².log", "con .csv"] {
        let invalid = parent.join(name);
        assert!(CompanyWorkspace::initialize(&invalid, "Example").is_err());
        assert!(save_memory_index(&index, &invalid.join("index.yaml")).is_err());
        assert!(!parent.exists());
    }
    assert!(save_memory_index(&index, &parent.join("index.yaml ")).is_err());
    assert!(!parent.exists());
}

#[cfg(windows)]
#[test]
fn windows_existing_alias_opens_the_same_folder_when_creating() {
    let root = tempfile::tempdir().unwrap();
    let ordinary = root.path().join("Daily");
    fs::create_dir(&ordinary).unwrap();
    fs::write(ordinary.join("report.csv"), "keep").unwrap();
    let alias = root.path().join("Daily.");
    let folder = crate::workspace_storage::create_root(&alias).unwrap();
    assert_eq!(folder.read("report.csv").unwrap(), b"keep");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn windows_directories_keep_native_names() {
    use std::os::windows::ffi::OsStringExt;

    let root = tempfile::tempdir().unwrap();
    let name = OsString::from_wide(&[0x41, 0xd800, 0x42]);
    let folder = root.path().join(&name);
    fs::create_dir(&folder).unwrap();
    let workspace = Workspace::open(&folder).unwrap();
    assert_eq!(workspace.root.file_name().unwrap(), name);
}

#[cfg(windows)]
#[test]
fn windows_unc_roots_are_rejected_without_accessing_a_share() {
    for path in [r"\\server\share\folder", r"\\?\UNC\server\share\folder"] {
        let error = crate::workspace_windows::check_creation(Path::new(path)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}

#[cfg(windows)]
#[test]
fn windows_verification_rejects_the_wrong_handle() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(first.path()).unwrap();
    let error =
        crate::workspace_windows::verify_root(second.path(), workspace.directory()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
}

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

    assert!(
        config
            .install_new(root.path(), Path::new("cash.yaml"), || {
                workbook.replace().map_err(|error| error.to_string())
            })
            .is_err()
    );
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
    let escaped_prefix = root
        .path()
        .join("..")
        .join(root.path().file_name().unwrap())
        .join("FINANCEWORKSPACE")
        .join("forecast.yaml");
    assert_eq!(workspace.absolute_within(&escaped_prefix), None);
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
        .install_new(root.path(), Path::new("cash.yaml"), || {
            fs::rename(&path, root.path().join("old.yaml")).unwrap();
            fs::write(&path, b"second").unwrap();
            Err("workbook unavailable".into())
        })
        .unwrap_err();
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
        .install_new(root.path(), Path::new("cash.yaml"), || {
            fs::remove_file(&path).unwrap();
            Err("workbook unavailable".into())
        })
        .unwrap_err();
    assert_eq!(error, "workbook unavailable");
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
