use super::run;
use serde_json::Value;

fn record_rent(root: &str) {
    let request = [
        "correction-record",
        root,
        "--slug",
        "warehouse-rent",
        "--type",
        "parametric",
        "--target",
        "Division---A",
        "--date",
        "2026-12-02",
        "--notes",
        "# Warehouse Rent",
        "--override-path",
        "expenses.0.amount",
        "--override-value",
        "12.5",
    ];
    let (first, second) = std::thread::scope(|scope| {
        let left = scope.spawn(|| run(&request));
        let right = scope.spawn(|| run(&request));
        (left.join().unwrap(), right.join().unwrap())
    });
    assert_ne!(
        first.status.success(),
        second.status.success(),
        "{first:?}, {second:?}"
    );
}

fn check_target_quoting(company: &std::path::Path, root: &str) {
    let long_unicode = format!("{}café", "cash ".repeat(24));
    let correction_dir = company.join(".fpa/corrections");
    for (slug, target, expected) in [
        (
            "split-lines",
            "line 1\n\nline 2",
            "target: 'line 1\n\n\n  line 2'\n".to_owned(),
        ),
        (
            "split-unicode",
            &long_unicode,
            format!(
                "target: \"{}cash\\\n  \\ {}caf\\xE9\"\n",
                "cash ".repeat(14),
                "cash ".repeat(9)
            ),
        ),
    ] {
        assert!(
            run(&[
                "correction-record",
                root,
                "--slug",
                slug,
                "--type",
                "context",
                "--target",
                target,
                "--date",
                "2026-12-02",
            ])
            .status
            .success()
        );
        let contents = std::fs::read_to_string(correction_dir.join(format!("{slug}.md"))).unwrap();
        assert!(
            contents.replace("\r\n", "\n").contains(&expected),
            "{contents:?}"
        );
    }
}

fn check_context(company: &std::path::Path, root: &str) {
    let context = run(&[
        "context-pack",
        root,
        "--task",
        "warehouse rent",
        "--category",
        "corrections",
    ]);
    let data: Value = serde_json::from_slice(&context.stdout).unwrap();
    assert_eq!(data["data"]["hit_count"], 1);
    assert!(
        data["data"]["pack"]
            .as_str()
            .unwrap()
            .contains("corrections/warehouse-rent.md")
    );
    let fallback = company.join(".fpa/decisions/ß-covenant.md");
    std::fs::write(&fallback, "Covenant evidence for the month.").unwrap();
    let context = run(&[
        "context-pack",
        root,
        "--task",
        "covenant",
        "--category",
        "decisions",
    ]);
    let data: Value = serde_json::from_slice(&context.stdout).unwrap();
    assert!(
        data["data"]["pack"]
            .as_str()
            .unwrap()
            .contains("## Ss Covenant")
    );
    assert_eq!(
        run(&["context-pack", root, "--task", "rent", "--limit", "0"])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn learning_cli_preserves_correction_history_and_reads_legacy_records() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    record_rent(root);
    let file = company.path().join(".fpa/corrections/warehouse-rent.md");
    let saved = std::fs::read_to_string(&file)
        .unwrap()
        .replace("\r\n", "\n");
    assert_eq!(
        saved,
        "---\ntype: parametric\ntarget: Division---A\nstatus: open\ndate: '2026-12-02'\noverride:\n  path: expenses.0.amount\n  value: 12.5\n---\n# Warehouse Rent\n"
    );
    let listed = run(&["correction-list", root, "--status", "open"]);
    let data: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(data["data"]["corrections"][0]["target"], "Division---A");
    check_target_quoting(company.path(), root);
    check_context(company.path(), root);
    let legacy = company.path().join(".fpa/corrections/legacy.md");
    std::fs::write(
        &legacy,
        "---\nunknown: Café\ntype: context\ntarget: &flag no\ndate: '2026-12-02'\n---\n",
    )
    .unwrap();
    let listed = run(&["correction-list", root]);
    let error: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(error["error"]["type"], "invalid_correction");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("legacy.md")
    );
    assert_eq!(
        std::fs::read_to_string(&file)
            .unwrap()
            .replace("\r\n", "\n"),
        saved
    );
}

#[test]
fn learning_cli_requires_a_decision_on_accepted_experiments() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let memory = company.path().join(".fpa");
    let experiments = memory.join("experiments/roll-forward.experiment.yaml");
    let proposal = "slug: roll-forward\ncreated: '2026-12-02'\nhypothesis: Retain the warehouse delivery schedule\n";
    std::fs::write(&experiments, proposal).unwrap();
    let listed = run(&["experiment-list", root, "--status", "draft"]);
    let data: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(data["data"]["experiments"][0]["slug"], "roll-forward");
    assert_eq!(data["data"]["experiments"][0]["snapshot"], Value::Null);
    std::fs::write(&experiments, format!("{proposal}status: accepted\n")).unwrap();
    let refused = run(&["experiment-list", root, "--status", "draft"]);
    let data: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(data["error"]["type"], "invalid_experiment");
    assert!(
        data["error"]["message"]
            .as_str()
            .unwrap()
            .contains("require a decision")
    );
}

#[test]
fn learning_cli_preserves_the_scorecard_on_failure() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let memory = company.path().join(".fpa");
    let forecast = "label: 2026-10\ncreated: '2026-11-01'\nassumptions: {}\npredicted: {cash: 10}\nscore:\n  fitness: 0.125\n  per_line: {ebitda: 0.025, cash: -0.01}\n  weights: {ebitda: 0.7, cash: 0.3}\n";
    std::fs::write(memory.join("forecasts/01.yaml"), forecast).unwrap();
    assert!(run(&["scorecard-render", root]).status.success());
    let card = memory.join("scorecard.md");
    let previous = std::fs::read(&card).unwrap();
    assert!(
        String::from_utf8_lossy(&previous)
            .contains("| 2026-10 | 0.1250 | ebitda +2.5%, cash -1.0% |")
    );
    for invalid in [
        forecast.replace("0.125", ".inf"),
        forecast.replace("'2026-11-01'", "2026-11-01"),
        forecast.replace("'2026-11-01'", "!!timestamp '2026-11-01'"),
        forecast.replace(
            "'2026-11-01'",
            "&when # publication date\n  !<tag:yaml.org,2002:timestamp> 2026-11-01",
        ),
        forecast.replace("assumptions: {}", "assumptions: {period: 2026-02-30}"),
        forecast.replace(
            "assumptions: {}",
            "assumptions: {period: 2026-11-01T15:00:00+24:00}",
        ),
    ] {
        std::fs::write(memory.join("forecasts/02.yaml"), invalid).unwrap();
        let refused = run(&["scorecard-render", root]);
        let data: Value = serde_json::from_slice(&refused.stdout).unwrap();
        assert_eq!(data["error"]["type"], "invalid_snapshot");
        assert_eq!(std::fs::read(&card).unwrap(), previous);
    }
    std::fs::write(
        memory.join("forecasts/02.yaml"),
        forecast.replace(
            "assumptions: {}",
            "assumptions: {period: !!timestamp &period 2026-11-01, previous: *period}",
        ),
    )
    .unwrap();
    assert!(run(&["scorecard-render", root]).status.success());
}

#[cfg(unix)]
#[test]
fn learning_cli_keeps_linked_records_outside_its_workspace() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().join("company");
    let root_text = root.to_str().unwrap();
    assert!(run(&["init", root_text]).status.success());
    let outside = company.path().join("outside.md");
    std::fs::write(
        &outside,
        "# Unregistered cargo receipt\nOutside company memory.",
    )
    .unwrap();
    let memory = root.join(".fpa");
    std::os::unix::fs::symlink(&outside, memory.join("decisions/linked.md")).unwrap();
    let context = run(&["context-pack", root_text, "--task", "unregistered"]);
    let data: serde_json::Value = serde_json::from_slice(&context.stdout).unwrap();
    assert_eq!(data["data"]["hit_count"], 0);
    let scorecard = memory.join("scorecard.md");
    std::fs::remove_file(&scorecard).unwrap();
    std::os::unix::fs::symlink(&outside, &scorecard).unwrap();
    assert_eq!(run(&["scorecard-render", root_text]).status.code(), Some(1));
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "# Unregistered cargo receipt\nOutside company memory."
    );
}
