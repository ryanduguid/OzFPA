use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

use cap_std::{ambient_authority, fs::Dir};

use crate::{
    CompanyWorkspace, load_portfolio,
    mcp::Fields,
    mcp_tools,
    mcp_workspace::Workspace,
    portfolio, verify_output_manifest,
    workspace_connectors::{self, install},
    workspace_storage::{self, WorkspaceStorage},
};

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn portfolio_client_root_and_dangling_symlink_errors() {
    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    chmod(&locked, 0o000);
    let through_missing = dir
        .path()
        .join("missing")
        .join("..")
        .join("locked")
        .join("sub");
    let res = portfolio::client_root(&through_missing);
    chmod(&locked, 0o700);
    assert!(res.is_err());

    let dangling = dir.path().join("dangling");
    symlink("/nonexistent/ozfpa/target", &dangling).unwrap();
    let manifest = dir.path().join("portfolio.yaml");
    fs::write(
        &manifest,
        format!(
            "library: test\nclients:\n- path: '{}'\n  type: retail\n",
            dangling.display()
        ),
    )
    .unwrap();
    assert!(load_portfolio(&manifest).is_err());
}

#[test]
fn portfolio_skill_unreadable_dir_errors() {
    let dir = tempfile::tempdir().unwrap();
    let client = dir.path().join("c1");
    let skill_dir = client.join("skills").join("generated").join("s1");
    fs::create_dir_all(&skill_dir).unwrap();
    chmod(&skill_dir, 0o000);
    let manifest = dir.path().join("portfolio.yaml");
    fs::write(
        &manifest,
        format!(
            "library: test\nclients:\n- path: '{}'\n  type: retail\n",
            client.display()
        ),
    )
    .unwrap();
    let p = load_portfolio(&manifest).unwrap();
    let res = p.find_recurring_skills("retail", 1);
    chmod(&skill_dir, 0o700);
    assert!(res.is_err());
}

#[test]
fn workspace_status_symlink_and_storage_permission_errors() {
    let dir = tempfile::tempdir().unwrap();
    let ws_root = dir.path().join("ws");
    CompanyWorkspace::initialize(&ws_root, "Acme").unwrap();
    let corrections = ws_root.join(".fpa").join("corrections");
    fs::remove_dir_all(&corrections).unwrap();
    symlink(dir.path(), &corrections).unwrap();
    let ws = CompanyWorkspace::open(&ws_root).unwrap().unwrap();
    assert!(ws.status().is_err());

    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    let handle = Dir::open_ambient_dir(&locked, ambient_authority()).unwrap();
    chmod(&locked, 0o000);
    let open_err = WorkspaceStorage::open(&locked.join("child"));
    let reg_err = workspace_storage::open_regular(&handle, "a.txt", false);
    let manifest_err = verify_output_manifest(&locked);
    chmod(&locked, 0o700);
    assert!(open_err.is_err());
    assert!(reg_err.is_err());
    assert!(manifest_err.is_err());
}

#[test]
fn mcp_and_connectors_permission_errors() {
    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    let ro = dir.path().join("ro");
    fs::create_dir(&ro).unwrap();
    fs::write(dir.path().join("ok.yaml"), "opening_cash: 10\nweeks: 1\n").unwrap();

    let ws = Workspace::open(dir.path()).unwrap();
    chmod(&locked, 0o000);
    chmod(&ro, 0o500);
    let mut parent = PathBuf::from("locked/sub");
    let parent_err = ws.resolve_parent(&mut parent);
    let fix_err = workspace_connectors::read_fixture(&locked.join("data.csv"));
    let cfg_err = mcp_tools::check_export_config(&ws, Path::new("locked/c.yaml"));
    let fields: Fields<'_> =
        serde_json::from_str(r#"{"config":"ok.yaml","out":"ro/out.xlsx"}"#).unwrap();
    let stage_err = mcp_tools::run(&ws, "cash13_workbook", &fields);
    chmod(&locked, 0o700);
    chmod(&ro, 0o700);

    assert!(parent_err.is_err());
    assert!(fix_err.is_err());
    assert!(cfg_err.is_err());
    assert!(stage_err.is_err());
}

#[test]
fn connector_install_permission_and_rollback_errors() {
    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    let locked_dir = Dir::open_ambient_dir(&locked, ambient_authority()).unwrap();
    chmod(&locked, 0o000);
    let inspect_err = install::inspect_bundle(&locked_dir, "b", &locked.join("b"), false);
    chmod(&locked, 0o700);
    assert!(inspect_err.is_err());

    let p1 = dir.path().join("p1");
    fs::create_dir_all(p1.join("b")).unwrap();
    let p1_dir = Dir::open_ambient_dir(&p1, ambient_authority()).unwrap();
    let rename_prev_err = install::install_bundle(&p1_dir, "b", &p1.join("b"), true, |_| {
        chmod(&p1, 0o555);
        Ok(())
    });
    chmod(&p1, 0o700);
    assert!(rename_prev_err.is_err());

    let p2 = dir.path().join("p2");
    fs::create_dir(&p2).unwrap();
    let p2_dir = Dir::open_ambient_dir(&p2, ambient_authority()).unwrap();
    let rename_new_err = install::install_bundle(&p2_dir, "b", &p2.join("b"), false, |_| {
        chmod(&p2, 0o555);
        Ok(())
    });
    chmod(&p2, 0o700);
    assert!(rename_new_err.is_err());
}
