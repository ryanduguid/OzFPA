use std::{
    fs,
    io::{self, Read},
    num::NonZeroUsize,
};

use cap_std::{ambient_authority, fs::Dir};

use crate::{
    ArchitectureProposal, CompanyWorkspace, Intake, IntakeFact, MappingRule, ModelRegistry,
    SourceRecord, diagnose_workspace, inspect_data_files,
    lineage_registry::{MappingRegistry, SourceRegistry},
    output_manifest, verify_output_manifest, workspace_learning, workspace_onboarding,
    workspace_storage::{self as storage, WorkspaceStorage, WriteMode},
};
#[cfg(unix)]
use crate::{coverage_core_tests::non_utf8_os, write_output_manifest};

#[test]
fn lineage_registry_covers_version_text_duplicates_and_overwrites() {
    for bad in [
        "schema_version: 'é'\n",
        "schema_version: '1.5'\n",
        "schema_version: []\n",
    ] {
        assert!(yaml_serde::from_str::<ModelRegistry>(bad).is_err(), "{bad}");
    }
    assert!(yaml_serde::from_str::<ModelRegistry>("schema_version: '1'\n").is_ok());
    assert!(yaml_serde::from_str::<ModelRegistry>("schema_version: true\n").is_ok());

    let mut rec = SourceRecord {
        source_id: "s1".into(),
        kind: "local_file".into(),
        location: " ".into(),
        entity: "Acme".into(),
        currency: "AUD".into(),
        periods: vec![],
        extraction_method: "csv".into(),
        refreshed_at: String::new(),
        notes: String::new(),
    };
    assert!(rec.validate().is_err());
    let dup = "schema_version: 1\nsources:\n- source_id: s1\n  kind: local_file\n  location: a.csv\n  entity: Acme\n  currency: AUD\n  extraction_method: csv\n- source_id: s1\n  kind: local_file\n  location: b.csv\n  entity: Acme\n  currency: AUD\n  extraction_method: csv\n";
    assert!(SourceRegistry::parse(dup).is_err());

    let mut sreg = SourceRegistry::default();
    rec.location = "a.csv".into();
    sreg.register(rec.clone(), false).unwrap();
    assert!(sreg.register(rec.clone(), false).is_err());
    sreg.register(rec, true).unwrap();

    let mut mreg = MappingRegistry::default();
    let rule = MappingRule {
        source_id: "s1".into(),
        source_value: "Sales".into(),
        target: "revenue".into(),
        status: "mapped".into(),
        rationale: String::new(),
    };
    mreg.register(rule.clone(), false).unwrap();
    assert!(mreg.register(rule.clone(), false).is_err());
    mreg.register(rule, true).unwrap();
}

#[test]
fn workspace_intake_learning_status_doctor_and_inspection_cover_edges() {
    let empty = Intake {
        schema_version: 1,
        business_name: "Acme".into(),
        facts: vec![],
        notes: String::new(),
    };
    assert!(empty.to_markdown().contains("facts: []"));
    assert!(!workspace_learning::windows_device_name(b"\xff.txt"));

    let dir = tempfile::tempdir().unwrap();
    CompanyWorkspace::initialize(dir.path(), "Acme").unwrap();
    fs::write(dir.path().join("photo.png"), b"png").unwrap();
    let insp = inspect_data_files(dir.path(), NonZeroUsize::new(10).unwrap()).unwrap();
    assert!(insp.files.iter().all(|f| f.path != "photo.png"));

    fs::remove_dir_all(dir.path().join(".fpa").join("decisions")).unwrap();
    let ws = CompanyWorkspace::open(dir.path()).unwrap().unwrap();
    let _ = ws.status().unwrap();
    assert!(!diagnose_workspace(dir.path()).healthy);

    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let locked = dir.path().join("locked_dir");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let _ = inspect_data_files(dir.path(), NonZeroUsize::new(10).unwrap()).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(dir.path(), dir.path().join(".fpa").join("decisions")).unwrap();
        assert!(ws.status().is_err());
        let sym_root = tempfile::tempdir().unwrap();
        symlink(dir.path(), sym_root.path().join(".fpa")).unwrap();
        assert!(!diagnose_workspace(sym_root.path()).healthy);
    }
}

#[test]
fn workspace_storage_covers_open_and_publication_edges() {
    let dir = tempfile::tempdir().unwrap();
    assert!(
        WorkspaceStorage::open(&dir.path().join("missing"))
            .unwrap()
            .is_none()
    );
    let file_path = dir.path().join("file.txt");
    fs::write(&file_path, "x").unwrap();
    assert!(WorkspaceStorage::open(&file_path).unwrap().is_none());

    let fpa_file = dir.path().join("fpa_is_file");
    fs::create_dir(&fpa_file).unwrap();
    fs::write(fpa_file.join(".fpa"), "not a dir").unwrap();
    assert!(WorkspaceStorage::open(&fpa_file).unwrap().is_none());

    let d = Dir::open_ambient_dir(dir.path(), ambient_authority()).unwrap();
    assert!(storage::read_record(&d, "nope.md").is_err());
    assert!(
        storage::publication_result(Err(io::ErrorKind::AlreadyExists.into()), WriteMode::Seed)
            .is_ok()
    );
}

#[cfg(unix)]
#[test]
fn workspace_storage_covers_unix_non_utf8_symlink_and_permission_errors() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("file.txt");
    fs::write(&file_path, "x").unwrap();
    let d = Dir::open_ambient_dir(dir.path(), ambient_authority()).unwrap();
    let rec_dir = dir.path().join("recs");
    fs::create_dir(&rec_dir).unwrap();
    fs::write(rec_dir.join(non_utf8_os(".md")), b"hi").unwrap();
    let rd = Dir::open_ambient_dir(&rec_dir, ambient_authority()).unwrap();
    assert!(storage::record_names(&rd, ".md").is_err());
    assert!(storage::read_records(&d, "recs", ".md").is_err());

    let ws_root = dir.path().join("ws_err");
    CompanyWorkspace::initialize(&ws_root, "Acme").unwrap();
    let ws_st = WorkspaceStorage::open(&ws_root).unwrap().unwrap();
    let lock_path = ws_root.join(".fpa/.registry.lock");
    let _ = fs::remove_file(&lock_path);
    fs::create_dir(&lock_path).unwrap();
    assert!(ws_st.read_consistent(|| Ok(())).is_err());
    symlink(&file_path, ws_root.join(".fpa/sym_sub")).unwrap();
    assert!(storage::existing_folder(&ws_st.memory, &["sym_sub"]).is_err());

    let ro = dir.path().join("ro");
    fs::create_dir(&ro).unwrap();
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o500)).unwrap();
    let ro_dir = Dir::open_ambient_dir(&ro, ambient_authority()).unwrap();
    assert!(storage::folder(&ro_dir, &["sub"], true).is_err());
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(WorkspaceStorage::open(&ro).is_err() && WorkspaceStorage::from_root(ro_dir).is_err());
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn workspace_onboarding_covers_profile_rendering_and_seed_checks() {
    let other_fact = IntakeFact {
        key: "custom_note".into(),
        topic: "custom_topic".into(),
        question: "Any note?".into(),
        answer: "Yes".into(),
        status: "confirmed".into(),
        confidence: 1.0,
        source_type: "user".into(),
        sources: vec![],
        alternatives: vec![],
    };
    let rendered = workspace_onboarding::render_profile("Acme", &[other_fact]);
    assert!(rendered.contains("## Other Context") && rendered.contains("source: user"));

    let dir = tempfile::tempdir().unwrap();
    CompanyWorkspace::initialize(dir.path(), "Acme").unwrap();
    let profile = dir.path().join(".fpa/business-profile.md");
    let mem = Dir::open_ambient_dir(dir.path().join(".fpa"), ambient_authority()).unwrap();
    fs::write(&profile, b"\xff\xfe").unwrap();
    assert!(!workspace_onboarding::can_replace_seed(&mem).unwrap());
    fs::remove_file(&profile).unwrap();
    fs::create_dir(&profile).unwrap();
    assert!(workspace_onboarding::can_replace_seed(&mem).is_err());
}

#[test]
fn workspace_onboarding_covers_render_overwrite_and_missing_profile() {
    let dir = tempfile::tempdir().unwrap();
    CompanyWorkspace::initialize(dir.path(), "Acme").unwrap();
    let ws = CompanyWorkspace::open(dir.path()).unwrap().unwrap();
    while let Some(q) = ws
        .intake()
        .unwrap()
        .next_questions(NonZeroUsize::new(1).unwrap())
        .into_iter()
        .next()
    {
        ws.record_intake(crate::IntakeRecord {
            key: q.key.into(),
            answer: "Yes".into(),
            source_type: "user".into(),
            confidence: None,
            topic: None,
            question: None,
            sources: vec![],
        })
        .unwrap();
    }
    let prop = ArchitectureProposal {
        summary: "Plan".into(),
        ..Default::default()
    };
    ws.render_onboarding(&prop, false).unwrap();
    assert!(ws.render_onboarding(&prop, false).is_err());
    ws.render_onboarding(&prop, true).unwrap();
    fs::remove_file(dir.path().join(".fpa/business-profile.md")).unwrap();
    ws.render_onboarding(&prop, true).unwrap();
}

struct FlakyReader<'a> {
    interrupted: bool,
    chunks: &'a [&'a [u8]],
    idx: usize,
}

impl Read for FlakyReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.interrupted {
            self.interrupted = true;
            return Err(io::ErrorKind::Interrupted.into());
        }
        let Some(chunk) = self.chunks.get(self.idx) else {
            return Ok(0);
        };
        self.idx += 1;
        buf[..chunk.len()].copy_from_slice(chunk);
        Ok(chunk.len())
    }
}

#[test]
fn output_manifest_covers_interrupted_pending_cr_exact_entry_and_errors() {
    let mut flaky = FlakyReader {
        interrupted: false,
        chunks: &[b"abc\r", b"def"],
        idx: 0,
    };
    assert_eq!(
        output_manifest::hash_reader(&mut flaky, true)
            .unwrap()
            .len(),
        64
    );
    assert!(!output_manifest::stream_matches(&mut &b"hello!"[..], b"hello").unwrap());

    let dir = tempfile::tempdir().unwrap();
    let d = Dir::open_ambient_dir(dir.path(), ambient_authority()).unwrap();
    assert!(output_manifest::require_exact_entry(&d, "manifest.json").is_err());
    let plain = dir.path().join("plain.txt");
    fs::write(&plain, "hi").unwrap();
    assert!(verify_output_manifest(&plain).is_err());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bad_dir = dir.path().join("nonutf8");
        fs::create_dir(&bad_dir).unwrap();
        fs::write(bad_dir.join(non_utf8_os(".txt")), b"x").unwrap();
        assert!(write_output_manifest(&bad_dir, &[]).is_err());

        let unread = dir.path().join("unread");
        fs::create_dir(&unread).unwrap();
        let secret = unread.join("secret.txt");
        fs::write(&secret, b"x").unwrap();
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
        let res = write_output_manifest(&unread, &[]);
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(res.is_err());

        let ro = dir.path().join("ro_out");
        fs::create_dir(&ro).unwrap();
        fs::write(ro.join("a.txt"), b"x").unwrap();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o500)).unwrap();
        let res = write_output_manifest(&ro, &[]);
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(res.is_err());
    }
}
