use std::{fs, path::Path};

use au_fpa_pack::recover_snapshot_actuals;
use serde_json::{Value, json};

use super::run;

#[path = "snapshot_tests.rs"]
mod snapshots;
#[path = "portfolio_validation_tests.rs"]
mod validation;

fn write(root: &Path, name: &str, contents: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn saved(label: &str, score: Value) -> Value {
    json!({"label": label, "created": "2026-11-18", "assumptions": {}, "predicted": {}, "score": score})
}

fn fitness(value: f64) -> Value {
    json!({"fitness": value, "per_line": {}, "weights": {}})
}

fn result(arguments: &[&str]) -> Value {
    let output = run(arguments);
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{arguments:?}: {output:?}"
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn refused(arguments: &[&str], message: &str) {
    let output = run(arguments);
    assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
    assert!(output.stdout.is_empty());
    assert!(
        str::from_utf8(&output.stderr).unwrap().contains(message),
        "{output:?}"
    );
}

#[test]
fn portfolio_commands_check_usage_and_support_relative_roots() {
    for command in [
        "snapshot-best",
        "snapshot-recover",
        "portfolio-mine",
        "portfolio-validate",
        "portfolio-skills",
    ] {
        let output = run(&[command, "--help"]);
        assert!(output.status.success() && output.stderr.is_empty());
        assert!(
            str::from_utf8(&output.stdout)
                .unwrap()
                .starts_with(&format!("Usage: au-fpa-pack {command} "))
        );
        refused(&[command], "Usage:");
    }
    for (arguments, message) in [
        (
            &["portfolio-mine", "absent.yaml", "services", "--min-support"][..],
            "Usage:",
        ),
        (
            &[
                "portfolio-mine",
                "absent.yaml",
                "services",
                "--min-support",
                "-1",
            ],
            "must be a positive integer",
        ),
        (
            &[
                "portfolio-mine",
                "absent.yaml",
                "services",
                "--dispersion-max",
                "wide",
            ],
            "must be a number",
        ),
        (
            &[
                "portfolio-skills",
                "absent.yaml",
                "services",
                "--dispersion-max",
                "1",
            ],
            "Usage:",
        ),
        (
            &[
                "portfolio-skills",
                "absent.yaml",
                "services",
                "--min-support",
                "1",
                "--min-support",
                "1",
            ],
            "Usage:",
        ),
    ] {
        refused(arguments, message);
    }

    let temp = tempfile::tempdir().unwrap();
    write(
        temp.path(),
        ".fpa/forecasts/side.snapshot.yaml",
        saved("local", fitness(0.1)).to_string(),
    );
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
        .current_dir(temp.path())
        .args(["snapshot-best", ""])
        .output()
        .unwrap();
    assert!(output.status.success() && output.stderr.is_empty());
    let found: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(found["label"], "local");

    let manifest = temp.path().join("portfolio.yaml");
    fs::write(
        &manifest,
        json!({"library":"unused","clients":[{"path":"","type":"demo"}]}).to_string(),
    )
    .unwrap();
    refused(
        &["portfolio-mine", manifest.to_str().unwrap(), "demo"],
        "portfolio client path must not be empty",
    );
}

#[test]
fn recovery_uses_recorded_signs_and_preserves_line_order() {
    let source = r#"{
        "label":"Fixture", "created":"2026-11-18", "assumptions":{},
        "predicted":{"revenue":110,"cash":-80,"margin":50,"profit":-10},
        "score":{"fitness":0.1,"weights":{},
                 "per_line":{"margin":3.5,"revenue":0.1,"cash":0.2,"profit":-1.25},
                 "actual_signs":{"revenue":1,"cash":-1,"margin":-1,"profit":1}}
    }"#;
    let values = recover_snapshot_actuals(source).unwrap();
    assert_eq!(
        values.keys().map(String::as_str).collect::<Vec<_>>(),
        ["margin", "revenue", "cash", "profit"]
    );
    assert_eq!(values["margin"], -20.0);
    assert_eq!(values["revenue"], 110.0 / 1.1);
    assert_eq!(values["cash"], -100.0);
    assert_eq!(values["profit"], 40.0);
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("snapshot.yaml");
    fs::write(&file, source).unwrap();
    assert_eq!(
        result(&["snapshot-recover", file.to_str().unwrap()]),
        serde_json::to_value(values).unwrap()
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), source);
    assert!(
        recover_snapshot_actuals(&saved("unscored", Value::Null).to_string())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn recovery_refuses_missing_ambiguous_and_numerically_unrecoverable_actuals() {
    let mut model = saved("Fixture", fitness(0.2));
    for (predicted, per_line, signs, message) in [
        (
            json!({"value": 8}),
            json!({"z": 0, "a": 0, "value": 0}),
            json!({"z": 1, "a": 1}),
            "cannot recover actuals for lines: ['a', 'value', 'z']",
        ),
        (
            json!({"cash": 0}),
            json!({"cash": -1}),
            Value::Null,
            "cannot recover actuals for lines: ['cash']",
        ),
        (
            json!({"cash": -90}),
            json!({"cash": 0.1}),
            Value::Null,
            "also fits a different negative actual",
        ),
        (
            json!({"cash": -90}),
            json!({"cash": 0}),
            json!({"cash": 1}),
            "does not have the recorded sign",
        ),
        (
            json!({"cash": 90}),
            json!({"cash": 0}),
            json!({"cash": 2}),
            "actual signs must be -1 or 1",
        ),
        (
            json!({"cash": 5}),
            json!({"cash": -0.999999999999}),
            json!({"cash": 1}),
            "forecast is too small relative to the actual",
        ),
        (
            json!({"cash": 1e308}),
            json!({"cash": -0.999999999999}),
            json!({"cash": 1}),
            "must have finite operands and result",
        ),
    ] {
        model["predicted"] = predicted;
        model["score"]["per_line"] = per_line;
        model["score"]["actual_signs"] = signs;
        let error = recover_snapshot_actuals(&model.to_string()).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
    model["predicted"] = json!({"cash": -100, "revenue": 110, "flip": 100});
    model["score"]["per_line"] = json!({"cash": 0, "revenue": 0.1, "flip": -2});
    model["score"]["actual_signs"] = Value::Null;
    let legacy = recover_snapshot_actuals(&model.to_string()).unwrap();
    assert_eq!(legacy["cash"], -100.0);
    assert_eq!(legacy["revenue"], 110.0 / 1.1);
    assert_eq!(legacy["flip"], -100.0);
}

#[test]
fn snapshot_selection_validates_every_saved_record_and_uses_filename_order() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path();
    let root = path.to_str().unwrap();
    let args = ["snapshot-best", root];
    assert_eq!(result(&args), Value::Null);
    for (name, label, score) in [
        ("0-unscored", "unscored", Value::Null),
        ("0-negative", "negative", fitness(-0.1)),
        ("b", "saved-first", fitness(0.125)),
        ("a", "earliest-name", fitness(0.125)),
        ("z", "higher-fitness", fitness(0.5)),
    ] {
        write(
            path,
            &format!(".fpa/forecasts/{name}.snapshot.yaml"),
            saved(label, score).to_string(),
        );
    }
    write(path, ".fpa/forecasts/aside.yaml", "not a snapshot");
    assert_eq!(
        result(&args),
        json!({
            "file":"a.snapshot.yaml", "label":"earliest-name", "created":"2026-11-18", "fitness":0.125
        })
    );
    write(
        path,
        ".fpa/forecasts/zz-invalid.snapshot.yaml",
        "missing: fields",
    );
    refused(&args, "zz-invalid.snapshot.yaml");
    assert!(!path.join(".fpa/.registry.lock").exists());
}

#[test]
fn mine_priors_uses_the_first_saved_override_and_the_same_type_population() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let mut refs = Vec::new();
    for (name, days, amount, kind) in [
        ("one", 30, 1, "services"),
        ("two", 31, 2, "services"),
        ("three", 32, 3, "services"),
        ("other", 1000, 500, "retail"),
        ("unscored", 10, 0, "services"),
    ] {
        let client = root.join(name);
        let score = if name == "unscored" {
            Value::Null
        } else {
            fitness(0.125)
        };
        let mut model = saved(name, score);
        model["assumptions"] = json!({"working_capital":{"dso_days":days,"dio_days":0},
            "capex_monthly":amount,"tax_rate":"0.25","da_monthly":false});
        write(&client, ".fpa/forecasts/a.snapshot.yaml", model.to_string());
        refs.push(json!({"path":client,"type":kind}));
    }
    let two = root.join("two");
    for (name, status, value) in [
        ("a", "open", 81),
        ("b", "applied", 33),
        ("c", "applied", 47),
    ] {
        write(
            &two,
            &format!(".fpa/corrections/{name}.md"),
            format!(
                "---\ntype: parametric\nstatus: {status}\ntarget: DSO\ndate: '2026-11-18'\noverride: {{path: working_capital.dso_days, value: {value}}}\n---\n"
            ),
        );
    }
    write(
        root,
        "portfolio.yaml",
        json!({"library":root.join("library"),"clients":refs}).to_string(),
    );
    let path = root.join("portfolio.yaml");
    let file = path.to_str().unwrap();
    let standard = result(&["portfolio-mine", file, "services"]);
    let standard = standard.as_array().unwrap();
    assert_eq!(
        standard
            .iter()
            .map(|prior| prior["driver"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "working_capital.dso_days",
            "working_capital.dio_days",
            "da_monthly"
        ]
    );
    assert_eq!(standard[0]["value"], 32.0);
    assert_eq!(
        standard[0]["support"],
        json!([root.join("one"), two, root.join("three")])
    );
    assert_eq!(standard[1]["dispersion"], 0.0);
    assert_eq!(standard[2]["value"], 0.0);
    for (cutoff, included) in [("0.40824829046386296", false), ("0.408248290463863", true)] {
        let priors = result(&[
            "portfolio-mine",
            file,
            "services",
            "--dispersion-max",
            cutoff,
        ]);
        let capex = priors
            .as_array()
            .unwrap()
            .iter()
            .find(|prior| prior["driver"] == "capex_monthly");
        assert_eq!(capex.is_some(), included);
        if let Some(prior) = capex {
            assert_eq!(prior["value"], 2.0);
            assert_eq!(prior["dispersion"], 0.408248290463863_f64);
        }
    }
    assert_eq!(
        result(&["portfolio-mine", file, "services", "--min-support", "4"]),
        json!([])
    );
    refused(
        &[
            "portfolio-mine",
            file,
            "services",
            "--dispersion-max",
            "NaN",
        ],
        "must be finite",
    );
    refused(
        &["portfolio-mine", file, "services", "--min-support", "0"],
        "must be at least 1",
    );
    assert!(!root.join("library").exists());
    assert!(!two.join(".fpa/.registry.lock").exists());
}

#[test]
fn recurring_skill_discovery_compares_bytes_without_creating_a_library() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let a = root.join("A");
    let b = root.join("B");
    let library = root.join("library");
    let bytes = b"# Common example\r\n\xff\n";
    for client in [&a, &b] {
        write(client, "skills/generated/recurring/SKILL.md", bytes);
        write(client, "skills/generated/ignorable.txt", b"a note");
    }
    fs::create_dir(a.join("skills/generated/empty")).unwrap();
    write(&a, "skills/generated/one-off/SKILL.md", "one occurrence");
    let manifest = root.join("portfolio.yaml");
    let normal = json!({"library": library, "clients": [
        {"path": a, "type": "dummy"}, {"path": b, "type": "dummy"}
    ]});
    fs::write(&manifest, normal.to_string()).unwrap();
    let path = manifest.to_str().unwrap();
    let receipt = result(&["portfolio-skills", path, "dummy", "--min-support", "2"]);
    assert_eq!(receipt.as_array().unwrap().len(), 1);
    assert_eq!(receipt[0]["name"], "recurring");
    assert_eq!(receipt[0]["support"], json!([a, b]));
    assert_eq!(
        receipt[0]["source_sha256"],
        "e53f5c4b3de51e73029edd6758fbded77f290c4d5429b63c57103fdcd6a1e49c"
    );
    let recorded = Path::new(receipt[0]["source"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(
        recorded,
        a.join("skills/generated/recurring").canonicalize().unwrap()
    );
    write(
        &b,
        "skills/generated/recurring/SKILL.md",
        b"# Common example\n\xff\n",
    );
    refused(
        &["portfolio-skills", path, "dummy", "--min-support", "2"],
        "has different content",
    );
    assert_eq!(result(&["portfolio-skills", path, "dummy"]), json!([]));
    assert!(!library.exists());
    assert_eq!(
        fs::read(a.join("skills/generated/recurring/SKILL.md")).unwrap(),
        bytes
    );

    let alias = b.join("pending").join("..").join("..").join("A");
    let mut duplicate = normal;
    duplicate["clients"][1] = json!({"path": alias, "type": "any other type"});
    fs::write(&manifest, duplicate.to_string()).unwrap();
    refused(&["portfolio-mine", path, "dummy"], "same workspace twice");
}

#[cfg(unix)]
#[test]
fn portfolio_rejects_linked_saved_contents_and_collapses_workspace_aliases() {
    use std::os::unix::fs::symlink;

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path();
    let client = path.join("client");
    let other = path.join("outside");
    write(
        &other,
        "evidence.snapshot.yaml",
        saved("external", fitness(0.1)).to_string(),
    );
    fs::create_dir_all(client.join(".fpa/forecasts")).unwrap();
    symlink(
        other.join("evidence.snapshot.yaml"),
        client.join(".fpa/forecasts/alias.snapshot.yaml"),
    )
    .unwrap();
    refused(
        &["snapshot-best", client.to_str().unwrap()],
        "must not contain symlinks",
    );

    symlink(&client, path.join("alias")).unwrap();
    write(
        path,
        "portfolio.yaml",
        json!({"library": "unused", "clients": [
            {"path": client,"type":"demo"}, {"path":path.join("alias"),"type":"different"}
        ]})
        .to_string(),
    );
    let manifest = path.join("portfolio.yaml");
    refused(
        &["portfolio-skills", manifest.to_str().unwrap(), "demo"],
        "same workspace twice",
    );

    fs::create_dir_all(client.join("skills/generated")).unwrap();
    write(&other, "SKILL.md", "outside");
    symlink(&other, client.join("skills/generated/alias")).unwrap();
    write(
        path,
        "portfolio.yaml",
        json!({"library": "unused", "clients": [
            {"path": client,"type":"demo"}
        ]})
        .to_string(),
    );
    refused(
        &["portfolio-skills", manifest.to_str().unwrap(), "demo"],
        "must not contain symlinks",
    );
}

#[cfg(unix)]
#[test]
fn portfolio_keeps_access_to_the_selected_directory_when_its_path_is_replaced() {
    use au_fpa_pack::load_portfolio;
    use std::os::unix::fs::symlink;

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let client = root.join("client");
    let outside = root.join("outside");
    let manifest = root.join("portfolio.yaml");
    fs::write(
        &manifest,
        json!({"library": "unused", "clients": [
            {"path": client, "type": "demo"},
            {"path": root.join("absent"), "type": "demo"}
        ]})
        .to_string(),
    )
    .unwrap();
    for (path, rate) in [(&client, 0.2), (&outside, 0.4)] {
        let mut snapshot = saved("fixture", fitness(0.1));
        snapshot["assumptions"]["tax_rate"] = json!(rate);
        write(
            path,
            ".fpa/forecasts/case.snapshot.yaml",
            snapshot.to_string(),
        );
        write(path, "skills/generated/common/SKILL.md", "# common");
    }
    let portfolio = load_portfolio(&manifest).unwrap();
    fs::rename(&client, root.join("previous-client")).unwrap();
    symlink(&outside, &client).unwrap();
    symlink(&outside, root.join("absent")).unwrap();

    let priors = portfolio.mine_priors("demo", 1, 0.15).unwrap();
    assert_eq!(priors.len(), 1);
    assert_eq!(priors[0].value, 0.2);
    assert_eq!(priors[0].support, [client.to_str().unwrap()]);
    assert!(
        portfolio
            .find_recurring_skills("demo", 2)
            .unwrap()
            .is_empty()
    );
    assert!(
        portfolio
            .find_recurring_skills("demo", 1)
            .unwrap_err()
            .contains("skill source directory changed")
    );
}
