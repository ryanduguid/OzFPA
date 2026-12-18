// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

use std::fs;
use std::path::Path;
use std::process::Command;

use au_fpa_pack::APPROVAL_STATEMENT;
use au_fpa_pack::ApprovalScope;
use au_fpa_pack::AttestedPriorValidation;
use au_fpa_pack::CompanyWorkspace;
use au_fpa_pack::ConfidentialityReview;
use au_fpa_pack::PriorCandidate;
use au_fpa_pack::PromotionApproval;
use au_fpa_pack::SkillCandidate;
use au_fpa_pack::approval_path;
use au_fpa_pack::attest_validation;
use au_fpa_pack::business_name;
use au_fpa_pack::check_prior_approval;
use au_fpa_pack::check_skill_approval;
use au_fpa_pack::load_library;
use au_fpa_pack::load_portfolio;
use au_fpa_pack::load_promotion_approval;
use au_fpa_pack::normalised_business_name;
use au_fpa_pack::prior_candidate_digest;
use au_fpa_pack::prior_digest_for;
use au_fpa_pack::promote_prior;
use au_fpa_pack::promote_skill;
use au_fpa_pack::record_promotion_approval;
use au_fpa_pack::record_screen_findings;
use au_fpa_pack::screen_prior_candidate;
use au_fpa_pack::screen_skill_candidate;
use au_fpa_pack::seed_from_library;
use au_fpa_pack::skill_candidate_digest;
use au_fpa_pack::skill_tree;
use au_fpa_pack::validation_is_attested;
use au_fpa_pack::withdraw_prior;
use au_fpa_pack::workspace_id;
use tempfile::TempDir;

const SAMPLE_MODEL_YAML: &str = include_str!("model.yaml");

fn make_client(root: &Path, heading: Option<&str>) -> String {
    CompanyWorkspace::initialize(root, heading.unwrap_or("Synthetic Client"))
        .expect("init workspace");
    if let Some(title) = heading {
        fs::write(
            root.join(".fpa").join("business-profile.md"),
            format!("# {title}\n\nSynthetic test client.\n"),
        )
        .expect("write profile");
    } else {
        let _ = fs::remove_file(root.join(".fpa").join("business-profile.md"));
    }
    root.to_string_lossy().into_owned()
}

fn make_scored_client(root: &Path, heading: &str, dso: f64) -> String {
    let path = make_client(root, Some(heading));
    let ws = CompanyWorkspace::open(root)
        .expect("open workspace")
        .expect("workspace present");
    let snap = format!(
        r#"{{"label":"s1","created":"2026-06-30","score_lines":["revenue"],"assumptions":{{"name":"On","start_month":"2026-07","horizon_months":1,"tax_rate":0.0,"da_monthly":0.0,"channels":[{{"name":"S","annual_revenue":1200.0,"cogs_pct":0.5,"seasonality":[1,1,1,1,1,1,1,1,1,1,1,1]}}],"opening_balances":{{"cash":0.0}},"working_capital":{{"dso_days":{dso},"dpo_days":0.0,"dio_days":0.0}}}}}}"#
    );
    ws.capture_snapshot("s1", &snap, false).expect("capture");
    ws.score_snapshot(
        "s1",
        "actuals:\n  revenue: 100.0\nweights:\n  revenue: 1.0\n",
        true,
    )
    .expect("score");
    path
}

fn write_manifest(path: &Path, kind: &str, clients: &[&str]) {
    let mut body = String::from("library: test\nclients:\n");
    for client in clients {
        body.push_str(&format!("- path: '{client}'\n  type: {kind}\n"));
    }
    fs::write(path, body).expect("write manifest");
}

fn make_prior_approval(
    candidate: &PriorCandidate,
    digest: &str,
    checks: Vec<String>,
    aliases: Vec<String>,
    notes: &str,
) -> PromotionApproval {
    PromotionApproval {
        purpose: "Seed default DSO benchmark for services clients".to_owned(),
        scope: ApprovalScope {
            business_type: candidate.business_type.clone(),
            driver: Some(candidate.driver.to_owned()),
            skill: None,
        },
        contributing_workspaces: candidate.support.clone(),
        authorisation_reference: "ENG-2026-SYNTH-001".to_owned(),
        candidate_digest: digest.to_owned(),
        confidentiality_review: ConfidentialityReview {
            reviewer: "Alex Reviewer".to_owned(),
            reviewed_on: "2026-12-18".to_owned(),
            notes: notes.to_owned(),
            automated_checks: checks,
        },
        approved_by: "Alex Reviewer".to_owned(),
        approved_at: "2026-12-18T00:00:00Z".to_owned(),
        allowed_files: Vec::new(),
        aliases_acknowledged: aliases,
        statement: APPROVAL_STATEMENT.to_owned(),
    }
}

fn make_attested(digest: &str, mean_delta: f64) -> AttestedPriorValidation {
    AttestedPriorValidation {
        mean_delta: Some(mean_delta),
        n_folds: 2,
        validated: true,
        refused_folds: 0,
        candidate_digest: digest.to_owned(),
        attestation: attest_validation(digest, 2, mean_delta),
    }
}

fn make_skill_approval(
    candidate: &SkillCandidate,
    digest: &str,
    allowed_files: Vec<String>,
    checks: Vec<String>,
) -> PromotionApproval {
    PromotionApproval {
        purpose: "Share close-pack skill".to_owned(),
        scope: ApprovalScope {
            business_type: candidate.business_type.clone(),
            driver: None,
            skill: Some(candidate.name.clone()),
        },
        contributing_workspaces: candidate.support.clone(),
        authorisation_reference: "ENG-2026-SYNTH-002".to_owned(),
        candidate_digest: digest.to_owned(),
        confidentiality_review: ConfidentialityReview {
            reviewer: "Alex Reviewer".to_owned(),
            reviewed_on: "2026-12-18".to_owned(),
            notes: "Checked.".to_owned(),
            automated_checks: checks,
        },
        approved_by: "Alex Reviewer".to_owned(),
        approved_at: "2026-12-18T00:00:00Z".to_owned(),
        allowed_files,
        aliases_acknowledged: Vec::new(),
        statement: APPROVAL_STATEMENT.to_owned(),
    }
}

#[test]
fn normalise_business_name_and_extract_heading() {
    assert_eq!(
        normalised_business_name("Wattlebank Joinery Pty Ltd"),
        "wattlebank joinery"
    );
    assert_eq!(
        normalised_business_name("Wattlebank Joinery (Newcastle) [AU] Limited"),
        "wattlebank joinery"
    );
    assert_eq!(normalised_business_name("Pty Ltd"), "");

    let dir = TempDir::new().expect("temp dir");
    let client = dir.path().join("alpha");
    make_client(&client, Some("Banksia Works Pty Ltd Business Profile"));
    assert_eq!(
        business_name(&client).expect("read business name"),
        Some("Banksia Works Pty Ltd".to_owned())
    );
}

#[test]
fn attestation_and_digest_handle_valid_tampered_and_non_finite_values() {
    let digest = "a".repeat(64);
    let stamp = attest_validation(&digest, 3, -0.0125);
    assert_eq!(stamp.len(), 64);
    assert!(validation_is_attested(&digest, 3, -0.0125, &stamp));
    assert!(!validation_is_attested(&digest, 2, -0.0125, &stamp));
    assert!(!validation_is_attested(&digest, 3, -0.0124, &stamp));
    assert!(!validation_is_attested(&digest, 3, -0.0125, "0"));

    assert!(prior_digest_for("services", "working_capital.dso_days", f64::NAN, &[]).is_err());
    assert!(prior_digest_for("services", "working_capital.dso_days", f64::INFINITY, &[]).is_err());
    for special in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let s = attest_validation(&digest, 2, special);
        assert!(validation_is_attested(&digest, 2, special, &s));
    }
}

#[test]
fn validate_prior_candidate_enforces_support_median_and_attestation() {
    let dir = TempDir::new().expect("temp dir");
    let c1 = make_scored_client(&dir.path().join("c1"), "Banksia Pty Ltd", 10.0);
    let c2 = make_scored_client(&dir.path().join("c2"), "Grevillea Pty Ltd", 20.0);
    let c3 = make_scored_client(&dir.path().join("c3"), "Waratah Pty Ltd", 15.0);
    let manifest = dir.path().join("portfolio.yaml");
    write_manifest(&manifest, "services", &[&c1, &c2]);
    let portfolio = load_portfolio(&manifest).expect("load portfolio");

    let good = PriorCandidate {
        business_type: "services".to_owned(),
        driver: "working_capital.dso_days",
        value: 15.0,
        support: vec![c1.clone(), c2.clone()],
        dispersion: 0.1,
    };
    let attested = portfolio
        .validate_prior_candidate(&good, 1.0)
        .expect("validate good candidate");
    assert!(attested.validated);
    assert_eq!(attested.n_folds, 2);
    assert!(validation_is_attested(
        &attested.candidate_digest,
        attested.n_folds,
        attested.mean_delta.expect("mean delta"),
        &attested.attestation
    ));

    let outside = PriorCandidate {
        support: vec![c1.clone(), c3.clone()],
        ..good.clone()
    };
    assert!(
        portfolio
            .validate_prior_candidate(&outside, 1.0)
            .expect_err("support outside portfolio must fail")
            .contains("outside the validated client list")
    );

    let wrong_val = PriorCandidate {
        value: 99.0,
        ..good.clone()
    };
    assert!(
        portfolio
            .validate_prior_candidate(&wrong_val, 1.0)
            .expect_err("wrong median must fail")
            .contains("not the validated median")
    );

    let m3 = dir.path().join("portfolio3.yaml");
    write_manifest(&m3, "services", &[&c1, &c2, &c3]);
    let p3 = load_portfolio(&m3).expect("load 3-client portfolio");
    let odd_cand = PriorCandidate {
        support: vec![c1, c2, c3],
        ..good
    };
    let odd_res = p3
        .validate_prior_candidate(&odd_cand, 1.0)
        .expect("odd median");
    assert_eq!(odd_res.n_folds, 3);
    assert!(odd_res.validated);
    assert_eq!(odd_res.clone(), odd_res);
    assert!(!format!("{odd_res:?}").is_empty());
}

#[test]
fn validate_prior_candidate_with_single_fold_returns_unattested() {
    let dir = TempDir::new().expect("temp dir");
    let c1 = make_scored_client(&dir.path().join("c1"), "Banksia Pty Ltd", 20.0);
    let manifest = dir.path().join("portfolio.yaml");
    write_manifest(&manifest, "services", &[&c1]);
    let portfolio = load_portfolio(&manifest).expect("load portfolio");
    let solo = PriorCandidate {
        business_type: "services".to_owned(),
        driver: "working_capital.dso_days",
        value: 20.0,
        support: vec![c1],
        dispersion: 0.0,
    };
    let res = portfolio
        .validate_prior_candidate(&solo, 1.0)
        .expect("single fold result");
    assert!(!res.validated);
    assert_eq!(res.n_folds, 1);
    assert!(res.attestation.is_empty());
}

#[test]
fn screen_detects_sensitive_patterns_and_ignores_fenced_dollars() {
    let dir = TempDir::new().expect("temp dir");
    let c1 = make_client(&dir.path().join("c1"), Some("Kookaburra Trading Pty Ltd"));
    let c2 = make_client(&dir.path().join("c2"), Some("Pty Ltd"));
    let skill_dir = dir.path().join("skill");
    fs::create_dir_all(&skill_dir).expect("mkdir skill");
    let sample_ids = format!(
        "{} {} {} {} {}, {} {} {} {}, {} {}-{} {}{}.\n",
        "ABN",
        "12",
        "345",
        "678",
        "901",
        "TFN",
        "123",
        "456",
        "789",
        "BSB",
        "062",
        "000",
        "1234",
        "5678",
    );
    fs::write(
        skill_dir.join("SKILL.md"),
        format!(
            "Contact finance@example.com or 0412 345 678.\n\
             {sample_ids}\
             Mentions Kookaburra Trading and revenue of $50,000.\n\
             ```\n$999 inside code fence\n```\n"
        ),
    )
    .expect("write skill");
    fs::write(
        skill_dir.join("clean.md"),
        "Only code:\n```\n$12345\n```\nNo prose dollars.\n",
    )
    .expect("write clean");

    let candidate = SkillCandidate {
        business_type: "services".to_owned(),
        name: "close-pack".to_owned(),
        support: vec![c1.clone(), c2],
        source: skill_dir,
        source_sha256: "b".repeat(64),
    };
    let findings = screen_skill_candidate(&candidate, None).expect("screen skill");
    let c1_id = workspace_id(Path::new(&c1)).expect("id");
    assert!(findings.contains(&"abn-like number in SKILL.md".to_owned()));
    assert!(findings.contains(&"tfn-like number in SKILL.md".to_owned()));
    assert!(findings.contains(&"email address in SKILL.md".to_owned()));
    assert!(findings.contains(&"australian phone number in SKILL.md".to_owned()));
    assert!(findings.contains(&"bank bsb or account number in SKILL.md".to_owned()));
    assert!(findings.contains(&"dollar amount in narrative in SKILL.md".to_owned()));
    assert!(findings.contains(&format!("business name of workspace {c1_id} in SKILL.md")));
    assert!(!findings.iter().any(|item| item.ends_with("clean.md")));
}

#[test]
fn approval_gate_enforces_aliases_notes_and_unidentifying_headings() {
    let dir = TempDir::new().expect("temp dir");
    let c1 = make_client(&dir.path().join("c1"), Some("Wattlebank Joinery Pty Ltd"));
    let c2 = make_client(&dir.path().join("c2"), Some("Wattlebank Joinery (Sydney)"));
    let candidate = PriorCandidate {
        business_type: "services".to_owned(),
        driver: "working_capital.dso_days",
        value: 35.0,
        support: vec![c1.clone(), c2.clone()],
        dispersion: 0.04,
    };
    let digest = prior_candidate_digest(&candidate).expect("digest");
    let id1 = workspace_id(Path::new(&c1)).expect("id1");
    let id2 = workspace_id(Path::new(&c2)).expect("id2");
    assert!(
        screen_prior_candidate(&candidate)
            .expect("screen prior")
            .is_empty()
    );

    // Missing approval in empty library -> refused.
    let empty_lib = dir.path().join("empty_lib");
    assert!(
        check_prior_approval(&empty_lib, &candidate)
            .expect_err("missing approval")
            .contains("no promotion approval recorded")
    );

    // Same normalised business name without alias acknowledgement -> refused.
    let lib1 = dir.path().join("lib1");
    let unacked = make_prior_approval(&candidate, &digest, vec![], vec![], "");
    record_promotion_approval(&lib1, unacked.clone()).expect("record");
    assert!(record_promotion_approval(&lib1, unacked).is_err());
    assert!(
        check_prior_approval(&lib1, &candidate)
            .expect_err("alias collision")
            .contains("aliases_acknowledged")
    );

    // Acknowledged aliases without review notes -> refused.
    let lib2 = dir.path().join("lib2");
    let no_notes = make_prior_approval(
        &candidate,
        &digest,
        vec![],
        vec![id1.clone(), id2.clone()],
        "",
    );
    record_promotion_approval(&lib2, no_notes).expect("record");
    assert!(
        check_prior_approval(&lib2, &candidate)
            .expect_err("missing notes")
            .contains("notes")
    );

    // Acknowledged aliases with notes -> passes.
    let lib3 = dir.path().join("lib3");
    let acked = make_prior_approval(
        &candidate,
        &digest,
        vec![],
        vec![id1, id2],
        "Distinct ASIC.",
    );
    record_promotion_approval(&lib3, acked).expect("record acked");
    assert_eq!(
        check_prior_approval(&lib3, &candidate)
            .expect("ok")
            .0
            .candidate_digest,
        digest
    );

    // Heading that normalises to empty ("Pty Ltd") -> refused as unidentifying.
    let lib4 = dir.path().join("lib4");
    let empty_name = make_client(&dir.path().join("c_empty"), Some("Pty Ltd"));
    let bad_cand = PriorCandidate {
        support: vec![c1, empty_name],
        ..candidate
    };
    let bad_dig = prior_candidate_digest(&bad_cand).expect("dig");
    record_promotion_approval(
        &lib4,
        make_prior_approval(&bad_cand, &bad_dig, vec![], vec![], "OK"),
    )
    .expect("record");
    assert!(check_prior_approval(&lib4, &bad_cand).is_err());
}

#[test]
fn load_and_record_screen_findings_reject_invalid_corrupt_and_mismatched() {
    let dir = TempDir::new().expect("temp dir");
    let lib = dir.path().join("library");
    assert!(load_promotion_approval(&lib, "not-a-digest").is_err());
    let valid_digest = "b".repeat(64);
    assert!(
        load_promotion_approval(&lib, &valid_digest)
            .expect("absent")
            .is_none()
    );

    // Directory at approval file path -> returns None.
    let dir_as_file = lib.join("approvals").join(format!("{valid_digest}.yaml"));
    fs::create_dir_all(&dir_as_file).expect("mkdir");
    assert!(
        load_promotion_approval(&lib, &valid_digest)
            .expect("dir")
            .is_none()
    );
    fs::remove_dir(&dir_as_file).expect("rmdir");

    // Corrupt YAML -> error.
    fs::write(&dir_as_file, "{not valid yaml: [").expect("write corrupt");
    assert!(load_promotion_approval(&lib, &valid_digest).is_err());

    // Mismatched candidate_digest inside file -> error.
    let c1 = make_client(&dir.path().join("c1"), Some("Banksia Pty Ltd"));
    let c2 = make_client(&dir.path().join("c2"), Some("Grevillea Pty Ltd"));
    let cand = PriorCandidate {
        business_type: "services".to_owned(),
        driver: "working_capital.dso_days",
        value: 30.0,
        support: vec![c1, c2],
        dispersion: 0.0,
    };
    let real_digest = prior_candidate_digest(&cand).expect("digest");
    let approval = make_prior_approval(&cand, &real_digest, vec![], vec![], "OK");
    fs::write(
        &dir_as_file,
        serde_json::to_string_pretty(&approval).expect("json"),
    )
    .expect("write");
    assert!(
        load_promotion_approval(&lib, &valid_digest)
            .expect_err("mismatch must fail")
            .contains("approves a different candidate")
    );

    // record_screen_findings rejects non-hex / traversal digest.
    assert!(record_screen_findings(&lib, "../escape", &approval, &[]).is_err());
}

#[test]
fn promote_append_seed_and_withdraw_prior_lifecycle() {
    let dir = TempDir::new().expect("temp dir");
    let lib = dir.path().join("library");
    let c1 = make_client(&dir.path().join("c1"), Some("Banksia Consulting Pty Ltd"));
    let c2 = make_client(&dir.path().join("c2"), Some("Grevillea Advisory Pty Ltd"));
    let target = dir.path().join("target_client");

    let cand1 = PriorCandidate {
        business_type: "services".to_owned(),
        driver: "working_capital.dso_days",
        value: 42.0,
        support: vec![c1.clone(), c2.clone()],
        dispersion: 0.03,
    };
    let d1 = prior_candidate_digest(&cand1).expect("d1");
    record_promotion_approval(&lib, make_prior_approval(&cand1, &d1, vec![], vec![], "OK"))
        .expect("rec1");
    let bogus = AttestedPriorValidation {
        attestation: "0".repeat(64),
        ..make_attested(&d1, -0.02)
    };
    assert!(promote_prior(&lib, &cand1, &bogus).is_err());
    promote_prior(&lib, &cand1, &make_attested(&d1, -0.02)).expect("promote 1");

    // Promote a second prior into the same non-empty priors/services.yaml file.
    let cand2 = PriorCandidate {
        driver: "working_capital.dpo_days",
        value: 25.0,
        ..cand1
    };
    let d2 = prior_candidate_digest(&cand2).expect("d2");
    record_promotion_approval(&lib, make_prior_approval(&cand2, &d2, vec![], vec![], "OK"))
        .expect("rec2");
    promote_prior(&lib, &cand2, &make_attested(&d2, -0.01)).expect("promote 2");
    assert_eq!(
        load_library(&lib).expect("load").priors["services"].len(),
        2
    );

    // Seeding into an uninitialised target creates .fpa/library-seeds.yaml on demand.
    let seeded = seed_from_library(&lib, "services", SAMPLE_MODEL_YAML, &target, "2026-12-18")
        .expect("seed creates .fpa");
    assert_eq!(seeded.seeds.len(), 2);
    assert!(target.join(".fpa").join("library-seeds.yaml").is_file());

    // Empty business type no-op does not require provenance/workspaces.yaml.
    let noop = seed_from_library(&lib, "retail", SAMPLE_MODEL_YAML, &target, "2026-12-18")
        .expect("noop seed");
    assert!(noop.seeds.is_empty());

    // Withdraw first prior reports seeded workspace and leaves second intact.
    assert_eq!(withdraw_prior(&lib, &d1).expect("withdraw").len(), 1);
    let lib_loaded = load_library(&lib).expect("reload");
    assert_eq!(lib_loaded.priors["services"].len(), 1);
    assert_eq!(lib_loaded.clone(), lib_loaded);
    assert!(!format!("{lib_loaded:?} {seeded:?}").is_empty());

    // Promote and immediately withdraw an unseeded prior (no provenance/seeds.yaml).
    let lib_unseeded = dir.path().join("unseeded");
    record_promotion_approval(
        &lib_unseeded,
        make_prior_approval(&cand2, &d2, vec![], vec![], "OK"),
    )
    .expect("rec unseeded");
    promote_prior(&lib_unseeded, &cand2, &make_attested(&d2, -0.01)).expect("promote unseeded");
    assert!(
        withdraw_prior(&lib_unseeded, &d2)
            .expect("withdraw unseeded")
            .is_empty()
    );
}

#[test]
fn seeding_refusals_catch_missing_tampered_digest_and_bad_override() {
    let dir = TempDir::new().expect("temp dir");
    let lib = dir.path().join("library");
    let c1 = make_client(&dir.path().join("c1"), Some("Banksia Consulting Pty Ltd"));
    let c2 = make_client(&dir.path().join("c2"), Some("Grevillea Advisory Pty Ltd"));
    let target = dir.path().join("target");
    make_client(&target, Some("Waratah Group Pty Ltd"));
    let cand = PriorCandidate {
        business_type: "services".to_owned(),
        driver: "working_capital.dso_days",
        value: 42.0,
        support: vec![c1, c2],
        dispersion: 0.03,
    };
    let digest = prior_candidate_digest(&cand).expect("digest");
    record_promotion_approval(
        &lib,
        make_prior_approval(&cand, &digest, vec![], vec![], "OK"),
    )
    .expect("rec");
    promote_prior(&lib, &cand, &make_attested(&digest, -0.02)).expect("promote");

    let prior_file = lib.join("priors/services.yaml");
    let original = fs::read_to_string(&prior_file).expect("read prior");

    // 1. Missing candidate_digest in stored prior.
    let no_digest = original.replace(&digest, "");
    fs::write(
        &prior_file,
        no_digest.replace("\"candidate_digest\": \"\"", "\"candidate_digest\": null"),
    )
    .expect("write");
    assert!(seed_from_library(&lib, "services", SAMPLE_MODEL_YAML, &target, "2026-12-18").is_err());

    // 2. Empty support_ids in stored prior ("none recorded").
    let mut parsed_pf: serde_json::Value = serde_json::from_str(&original).expect("json");
    parsed_pf["priors"][0]["support_ids"] = serde_json::json!([]);
    fs::write(
        &prior_file,
        serde_json::to_string_pretty(&parsed_pf).expect("json"),
    )
    .expect("write");
    assert!(
        seed_from_library(&lib, "services", SAMPLE_MODEL_YAML, &target, "2026-12-18")
            .expect_err("empty support_ids")
            .contains("none recorded")
    );

    // 3. Tampered value (digest mismatch).
    fs::write(&prior_file, original.replace("42.0", "99.0")).expect("write tampered");
    assert!(
        seed_from_library(&lib, "services", SAMPLE_MODEL_YAML, &target, "2026-12-18")
            .expect_err("tampered value")
            .contains("edited after promotion")
    );

    // 3. Missing approval file.
    fs::write(&prior_file, &original).expect("restore");
    let app_path = lib.join("approvals").join(format!("{digest}.yaml"));
    let saved_app = fs::read_to_string(&app_path).expect("read app");
    fs::remove_file(&app_path).expect("rm app");
    assert!(
        seed_from_library(&lib, "services", SAMPLE_MODEL_YAML, &target, "2026-12-18")
            .expect_err("missing approval")
            .contains("is not in the library")
    );
    fs::write(&app_path, saved_app).expect("restore app");

    // 4. Invalid target config YAML (override path missing / invalid config).
    assert!(seed_from_library(&lib, "services", "name: Minimal\n", &target, "2026-12-18").is_err());
}

#[test]
fn promote_skill_nested_dirs_unreviewed_findings_and_traversal() {
    let dir = TempDir::new().expect("temp dir");
    let c1 = make_client(&dir.path().join("c1"), Some("Banksia Consulting Pty Ltd"));
    let c2 = make_client(&dir.path().join("c2"), Some("Grevillea Advisory Pty Ltd"));
    let skill_dir = dir.path().join("skill_src");
    fs::create_dir_all(skill_dir.join("sub")).expect("mkdir sub");
    fs::write(
        skill_dir.join("SKILL.md"),
        "# Close Pack\nContact test@example.com\n",
    )
    .expect("write skill");
    fs::write(skill_dir.join("sub/notes.txt"), "Nested note.\n").expect("write sub");

    let cand = SkillCandidate {
        business_type: "services".to_owned(),
        name: "close-pack".to_owned(),
        support: vec![c1, c2],
        source: skill_dir,
        source_sha256: "c".repeat(64),
    };
    let tree = skill_tree(&cand).expect("tree");
    let digest = skill_candidate_digest(&cand, Some(&tree)).expect("digest");
    let allowed = vec!["SKILL.md".to_owned(), "sub/notes.txt".to_owned()];

    // Unreviewed finding (email address omitted from automated_checks) -> refused.
    let lib1 = dir.path().join("lib1");
    record_promotion_approval(
        &lib1,
        make_skill_approval(&cand, &digest, allowed.clone(), vec![]),
    )
    .expect("rec unreviewed");
    assert!(check_skill_approval(&lib1, &cand, Some(&tree)).is_err());

    // Missing file from allowed_files -> refused.
    let lib2 = dir.path().join("lib2");
    let checks = vec!["email address in SKILL.md".to_owned()];
    record_promotion_approval(
        &lib2,
        make_skill_approval(&cand, &digest, vec!["SKILL.md".into()], checks.clone()),
    )
    .expect("rec partial");
    assert!(check_skill_approval(&lib2, &cand, Some(&tree)).is_err());

    // Path traversal skill name -> refused.
    let bad = SkillCandidate {
        name: "../escape".into(),
        ..cand.clone()
    };
    assert!(
        promote_skill(&lib2, &bad)
            .expect_err("traversal")
            .contains("unsafe library name")
    );

    // Reviewed findings + nested file in allowed_files -> promotes nested tree cleanly.
    let lib3 = dir.path().join("lib3");
    record_promotion_approval(&lib3, make_skill_approval(&cand, &digest, allowed, checks))
        .expect("rec full");
    promote_skill(&lib3, &cand).expect("promote nested skill");
    assert!(lib3.join("skills/close-pack/sub/notes.txt").is_file());
    assert_eq!(
        load_library(&lib3).expect("load").skills,
        vec!["close-pack"]
    );
}

#[test]
fn portfolio_library_cli_commands_round_trip() {
    let dir = TempDir::new().expect("temp dir");
    let lib = dir.path().join("library");
    let c1 = make_client(&dir.path().join("c1"), Some("Banksia Consulting Pty Ltd"));
    let c2 = make_client(&dir.path().join("c2"), Some("Grevillea Advisory Pty Ltd"));
    let candidate = PriorCandidate {
        business_type: "services".to_owned(),
        driver: "working_capital.dso_days",
        value: 30.0,
        support: vec![c1, c2],
        dispersion: 0.01,
    };
    let digest = prior_candidate_digest(&candidate).expect("digest");
    let approval = make_prior_approval(&candidate, &digest, vec![], vec![], "OK");
    let approval_yaml = dir.path().join("approval.yaml");
    fs::write(
        &approval_yaml,
        serde_json::to_string_pretty(&approval).expect("json"),
    )
    .expect("write");
    let exe = env!("CARGO_BIN_EXE_au-fpa-pack");
    let lib_str = lib.to_str().expect("utf8");
    let run_cli = |args: &[&str]| {
        let out = Command::new(exe).args(args).output().expect("run cli");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    run_cli(&[
        "portfolio-approval-record",
        lib_str,
        approval_yaml.to_str().expect("utf8"),
    ]);
    let loaded_out = run_cli(&["portfolio-approval-load", lib_str, &digest]);
    let parsed: serde_json::Value = serde_json::from_slice(&loaded_out).expect("json");
    assert_eq!(parsed["candidate_digest"].as_str(), Some(digest.as_str()));
    run_cli(&["portfolio-library", lib_str]);
    promote_prior(&lib, &candidate, &make_attested(&digest, 0.08)).expect("promote");
    let target = dir.path().join("cli-target");
    make_client(&target, Some("Wattle Advisory Pty Ltd"));
    let cfg = dir.path().join("cfg.yaml");
    fs::write(&cfg, SAMPLE_MODEL_YAML).expect("write cfg");
    run_cli(&[
        "portfolio-seed",
        lib_str,
        "services",
        cfg.to_str().expect("utf8"),
        target.to_str().expect("utf8"),
        "--seeded-at",
        "2026-12-18",
    ]);
    run_cli(&["portfolio-withdraw", lib_str, &digest]);
}

#[test]
fn approval_normalise_and_business_name_edge_cases() {
    let dir = TempDir::new().expect("temp dir");
    let c1 = make_client(&dir.path().join("c1"), Some("Kookaburra Services Pty Ltd"));
    let c2 = make_client(&dir.path().join("c2"), Some("Lyrebird Services Pty Ltd"));
    let cand = PriorCandidate {
        business_type: "services".to_owned(),
        driver: "working_capital.dso_days",
        value: 28.0,
        support: vec![c1.clone(), c2.clone()],
        dispersion: 0.02,
    };
    let digest = prior_candidate_digest(&cand).expect("digest");
    let base = make_prior_approval(&cand, &digest, vec![], vec![], "Reviewed");
    let minimal = format!(
        concat!(
            "{{\"purpose\":\"p\",\"scope\":{{\"business_type\":\"services\",",
            "\"driver\":\"working_capital.dso_days\"}},\"contributing_workspaces\":[\"{0}\",\"{1}\"],",
            "\"authorisation_reference\":\"ENG-1\",\"candidate_digest\":\"{2}\",",
            "\"confidentiality_review\":{{\"reviewer\":\"R\",\"reviewed_on\":\"2026-12-18\"}},",
            "\"approved_by\":\"R\",\"approved_at\":\"2026-12-18\"}}"
        ),
        workspace_id(Path::new(&c1)).expect("id1"),
        workspace_id(Path::new(&c2)).expect("id2"),
        digest
    );
    let parsed: PromotionApproval = serde_json::from_str(&minimal).expect("default statement");
    assert_eq!(
        parsed.normalise().expect("ok").statement,
        APPROVAL_STATEMENT
    );

    assert!(
        PromotionApproval {
            purpose: " ".into(),
            ..base.clone()
        }
        .normalise()
        .is_err()
    );
    assert!(
        PromotionApproval {
            candidate_digest: "bad".into(),
            ..base.clone()
        }
        .normalise()
        .is_err()
    );
    assert!(
        PromotionApproval {
            contributing_workspaces: vec![],
            ..base.clone()
        }
        .normalise()
        .is_err()
    );
    assert!(
        PromotionApproval {
            statement: "edited".into(),
            ..base.clone()
        }
        .normalise()
        .is_err()
    );
    let bad_date = ConfidentialityReview {
        reviewed_on: "18-12-2026".into(),
        ..base.confidentiality_review.clone()
    };
    assert!(
        PromotionApproval {
            confidentiality_review: bad_date,
            ..base.clone()
        }
        .normalise()
        .is_err()
    );
    let both_scopes = ApprovalScope {
        business_type: "services".into(),
        driver: Some("d".into()),
        skill: Some("s".into()),
    };
    assert!(
        PromotionApproval {
            scope: both_scopes,
            ..base
        }
        .normalise()
        .is_err()
    );

    let plain = dir.path().join("plain");
    fs::create_dir_all(&plain).expect("mkdir");
    assert_eq!(business_name(&plain).expect("non-ws"), None);
    let no_prof = dir.path().join("no-prof");
    make_client(&no_prof, None);
    assert_eq!(business_name(&no_prof).expect("no-prof"), None);
    fs::write(no_prof.join(".fpa/business-profile.md"), "No heading\n").expect("write");
    assert_eq!(business_name(&no_prof).expect("no-head"), None);
}

#[test]
fn check_approval_scope_contributor_and_empty_file_edges() {
    let dir = TempDir::new().expect("temp dir");
    let c1 = make_client(&dir.path().join("c1"), Some("Kookaburra Services Pty Ltd"));
    let c2 = make_client(&dir.path().join("c2"), Some("Lyrebird Services Pty Ltd"));
    let c3 = make_client(&dir.path().join("c3"), Some("Brolga Services Pty Ltd"));
    let cand = PriorCandidate {
        business_type: "services".to_owned(),
        driver: "working_capital.dso_days",
        value: 28.0,
        support: vec![c1.clone(), c2.clone()],
        dispersion: 0.02,
    };
    let digest = prior_candidate_digest(&cand).expect("digest");
    let base = make_prior_approval(&cand, &digest, vec![], vec![], "OK");

    let check_scope = |name: &str, scope: ApprovalScope, needle: &str| {
        let lib = dir.path().join(name);
        record_promotion_approval(
            &lib,
            PromotionApproval {
                scope,
                ..base.clone()
            },
        )
        .expect("rec");
        assert!(
            check_prior_approval(&lib, &cand)
                .expect_err(name)
                .contains(needle)
        );
    };
    check_scope(
        "bad_type",
        ApprovalScope {
            business_type: "retail".into(),
            driver: Some(cand.driver.into()),
            skill: None,
        },
        "business type",
    );
    check_scope(
        "bad_drv",
        ApprovalScope {
            business_type: "services".into(),
            driver: Some("revenue.growth".into()),
            skill: None,
        },
        "driver",
    );

    let lib_ws = dir.path().join("bad_ws");
    record_promotion_approval(
        &lib_ws,
        PromotionApproval {
            contributing_workspaces: vec![c1.clone(), c3],
            ..base.clone()
        },
    )
    .expect("rec");
    assert!(
        check_prior_approval(&lib_ws, &cand)
            .expect_err("ws")
            .contains("contributing_workspaces")
    );

    // Single support contributor & missing heading client.
    let solo = PriorCandidate {
        support: vec![c1.clone()],
        ..cand.clone()
    };
    let solo_dig = prior_candidate_digest(&solo).expect("dig");
    let lib_solo = dir.path().join("solo");
    record_promotion_approval(
        &lib_solo,
        make_prior_approval(&solo, &solo_dig, vec![], vec![], "OK"),
    )
    .expect("rec");
    assert!(
        check_prior_approval(&lib_solo, &solo)
            .expect_err("solo")
            .contains("at least two")
    );

    let no_prof = dir.path().join("no_prof");
    make_client(&no_prof, None);
    let nn = PriorCandidate {
        support: vec![c1, no_prof.to_string_lossy().into_owned()],
        ..cand
    };
    let nn_dig = prior_candidate_digest(&nn).expect("dig");
    let lib_nn = dir.path().join("nn");
    record_promotion_approval(
        &lib_nn,
        make_prior_approval(&nn, &nn_dig, vec![], vec![], "OK"),
    )
    .expect("rec");
    assert!(
        check_prior_approval(&lib_nn, &nn)
            .expect_err("nn")
            .contains("distinct client")
    );
}

#[test]
fn promote_validation_empty_files_and_skill_scope_mismatches() {
    let dir = TempDir::new().expect("temp dir");
    let c1 = make_client(&dir.path().join("c1"), Some("Kookaburra Services Pty Ltd"));
    let c2 = make_client(&dir.path().join("c2"), Some("Lyrebird Services Pty Ltd"));
    let cand = PriorCandidate {
        business_type: "services".to_owned(),
        driver: "working_capital.dso_days",
        value: 28.0,
        support: vec![c1.clone(), c2.clone()],
        dispersion: 0.02,
    };
    let digest = prior_candidate_digest(&cand).expect("digest");
    let lib = dir.path().join("lib");
    fs::create_dir_all(lib.join("priors")).expect("mkdir");
    fs::create_dir_all(lib.join("provenance")).expect("mkdir");
    fs::write(lib.join("priors/empty.yaml"), "  \n").expect("write");
    fs::write(lib.join("priors/services.yaml"), " \n").expect("write");
    fs::write(lib.join("provenance/workspaces.yaml"), " \n").expect("write");
    assert!(
        load_library(&lib)
            .expect("load")
            .priors
            .contains_key("empty")
    );
    assert!(withdraw_prior(&lib, &digest).is_err());

    let no_delta = AttestedPriorValidation {
        mean_delta: None,
        ..make_attested(&digest, 0.1)
    };
    assert!(promote_prior(&lib, &cand, &no_delta).is_err());
    let unval = AttestedPriorValidation {
        validated: false,
        ..make_attested(&digest, 0.1)
    };
    assert!(promote_prior(&lib, &cand, &unval).is_err());
    assert!(promote_prior(&lib, &cand, &make_attested(&"0".repeat(64), 0.1)).is_err());

    record_promotion_approval(
        &lib,
        make_prior_approval(&cand, &digest, vec![], vec![], "OK"),
    )
    .expect("rec");
    promote_prior(&lib, &cand, &make_attested(&digest, 0.05)).expect("promote empty file");
    let recv = dir.path().join("recv");
    make_client(&recv, Some("Emu Services Pty Ltd"));
    fs::write(recv.join(".fpa/library-seeds.yaml"), " \n").expect("empty");
    fs::write(lib.join("provenance/seeds.yaml"), " \n").expect("empty");
    seed_from_library(&lib, "services", SAMPLE_MODEL_YAML, &recv, "2026-12-18").expect("seed 1");
    seed_from_library(&lib, "services", SAMPLE_MODEL_YAML, &recv, "2026-12-19").expect("seed 2");
    fs::write(
        lib.join("provenance/workspaces.yaml"),
        "{\"schema_version\":1,\"workspaces\":{}}\n",
    )
    .expect("clear");
    assert!(seed_from_library(&lib, "services", SAMPLE_MODEL_YAML, &recv, "2026-12-20").is_err());
    assert!(
        withdraw_prior(&lib, &digest)
            .expect("withdraw unresolved")
            .is_empty()
    );

    // Skill scope mismatches (missing approval, wrong type, wrong skill).
    let sk_dir = dir.path().join("sk");
    fs::create_dir_all(&sk_dir).expect("mkdir");
    fs::write(sk_dir.join("SKILL.md"), "# Skill\nSafe.\n").expect("write");
    let sk = SkillCandidate {
        business_type: "services".into(),
        name: "nest-skill".into(),
        support: vec![c1, c2],
        source: sk_dir,
        source_sha256: "a".repeat(64),
    };
    assert!(check_skill_approval(&lib, &sk, None).is_err());
    let sk_dig = skill_candidate_digest(&sk, None).expect("dig");
    let mut sk_app = make_skill_approval(&sk, &sk_dig, vec!["SKILL.md".into()], vec![]);
    sk_app.scope.business_type = "other".into();
    record_promotion_approval(&lib, sk_app.clone()).expect("rec");
    assert!(
        check_skill_approval(&lib, &sk, None)
            .expect_err("type")
            .contains("business type")
    );
    let lib2 = dir.path().join("lib2");
    sk_app.scope.business_type = "services".into();
    sk_app.scope.skill = Some("other".into());
    record_promotion_approval(&lib2, sk_app).expect("rec");
    assert!(
        check_skill_approval(&lib2, &sk, None)
            .expect_err("skill")
            .contains("skill")
    );
}

#[test]
fn symlink_refusals_protect_skills_approvals_and_library_paths() {
    let dir = TempDir::new().expect("temp dir");
    let outside = dir.path().join("outside.txt");
    fs::write(&outside, "secret").expect("write outside");
    let sk_dir = dir.path().join("sk");
    fs::create_dir_all(&sk_dir).expect("mkdir");
    let link = sk_dir.join("link.txt");
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&outside, &link).is_ok();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(&outside, &link).is_ok();
    if !linked {
        return;
    }
    let sk = SkillCandidate {
        business_type: "services".into(),
        name: "bad-link".into(),
        support: vec![],
        source: sk_dir,
        source_sha256: "a".repeat(64),
    };
    assert!(skill_tree(&sk).is_err());

    let lib = dir.path().join("lib");
    fs::create_dir_all(lib.join("approvals")).expect("mkdir approvals");
    let digest = "d".repeat(64);
    let app_link = lib.join("approvals").join(format!("{digest}.yaml"));
    #[cfg(unix)]
    let _ = std::os::unix::fs::symlink(&outside, &app_link);
    #[cfg(windows)]
    let _ = std::os::windows::fs::symlink_file(&outside, &app_link);
    assert!(load_promotion_approval(&lib, &digest).is_err());
}

#[test]
fn edge_coverage_for_nan_validation_empty_seeds_and_screen_without_profile() {
    let dir = TempDir::new().expect("temp dir");
    let c1 = make_client(&dir.path().join("c1"), Some("Grevillea Trading Pty Ltd"));
    let c2 = make_client(&dir.path().join("c2"), Some("Melaleuca Trading Pty Ltd"));
    let no_prof = dir.path().join("no-profile");
    fs::create_dir_all(&no_prof).expect("mkdir no-prof");
    let no_prof_str = no_prof.to_string_lossy().into_owned();

    // Screen a workspace without .fpa/business-profile.md and exercise NUL path rejection.
    let screen_cand = PriorCandidate {
        business_type: "services".to_owned(),
        driver: "working_capital.dso_days",
        value: 20.0,
        support: vec![c1.clone(), no_prof_str],
        dispersion: 0.0,
    };
    assert!(
        screen_prior_candidate(&screen_cand)
            .expect("screen")
            .is_empty()
    );
    assert!(load_promotion_approval(Path::new("bad\0lib"), &"a".repeat(64)).is_err());

    // Non-finite validation candidate median -> error.
    let manifest = dir.path().join("nan-portfolio.yaml");
    write_manifest(&manifest, "services", &[&c1, &c2]);
    let portfolio = load_portfolio(&manifest).expect("load portfolio");
    let nan_cand = PriorCandidate {
        business_type: "services".to_owned(),
        driver: "working_capital.dso_days",
        value: f64::NAN,
        support: vec![c1.clone(), c2.clone()],
        dispersion: 0.0,
    };
    assert!(
        portfolio
            .validate_prior_candidate(&nan_cand, 1.0)
            .expect_err("nan median")
            .contains("finite")
    );

    // Withdraw when provenance/seeds.yaml is empty and a second unrelated prior YAML exists.
    let lib = dir.path().join("lib");
    let cand = PriorCandidate {
        business_type: "services".to_owned(),
        driver: "working_capital.dso_days",
        value: 25.0,
        support: vec![c1, c2],
        dispersion: 0.01,
    };
    let digest = prior_candidate_digest(&cand).expect("digest");
    record_promotion_approval(
        &lib,
        make_prior_approval(&cand, &digest, vec![], vec![], "OK"),
    )
    .expect("rec");
    promote_prior(&lib, &cand, &make_attested(&digest, 0.05)).expect("promote");
    fs::write(lib.join("provenance/seeds.yaml"), "   \n").expect("empty seeds");
    fs::write(lib.join("priors/README.txt"), "ignored\n").expect("non-yaml");
    fs::write(
        lib.join("priors/other.yaml"),
        "{\"type\":\"other\",\"priors\":[{\"driver\":\"tax_rate\",\"value\":0.25}]}\n",
    )
    .expect("other prior");
    assert!(withdraw_prior(&lib, &digest).expect("withdraw").is_empty());

    // Open error other than AlreadyExists when approvals/<digest>.yaml is a directory.
    let lib_err = dir.path().join("lib-err");
    let dir_target = approval_path(&lib_err, &digest);
    fs::create_dir_all(&dir_target).expect("mkdir conflict");
    assert!(
        record_promotion_approval(
            &lib_err,
            make_prior_approval(&cand, &digest, vec![], vec![], "OK"),
        )
        .is_err()
    );

    // On Unix, O_CREAT | O_EXCL on an existing directory returns EEXIST (AlreadyExists).
    // Use a read-only approvals directory to exercise the non-AlreadyExists open error branch.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let lib_ro = dir.path().join("lib-ro");
        let approvals_ro = lib_ro.join("approvals");
        fs::create_dir_all(&approvals_ro).expect("mkdir ro");
        fs::set_permissions(&approvals_ro, fs::Permissions::from_mode(0o555)).expect("chmod ro");
        let err = record_promotion_approval(
            &lib_ro,
            make_prior_approval(&cand, &digest, vec![], vec![], "OK"),
        )
        .expect_err("read-only approvals directory must fail");
        fs::set_permissions(&approvals_ro, fs::Permissions::from_mode(0o755)).expect("chmod rw");
        assert!(!err.contains("already recorded"), "unexpected error: {err}");
    }
}
