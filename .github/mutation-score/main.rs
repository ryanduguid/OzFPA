// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! Measure 4 Australian calendar boundary mutations against `tests/test_au_calendar.py`
//! and emit `mutation-summary/{badge.json,report.md}`.
//!
//! Replaces `.github/mutation-score/measure.py`.

#![forbid(unsafe_code)]

use serde_json::json;
use std::env;
use std::error::Error;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::ExitCode;
use std::process::Stdio;
use std::thread;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;
use tempfile::TempDir;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const SOURCE: &str = "pyfpa/au/calendar.py";
const TEST: &str = "tests/test_au_calendar.py";
const TIMEOUT: Duration = Duration::from_secs(90);

const CASES: [(&str, &str, &str); 4] = [
    (
        "test_fy_year_boundary",
        "+ 1 if p.month >= 7",
        "+ 1 if p.month > 7",
    ),
    (
        "test_fy_quarter_labels_track_july_start",
        "((p.month - 7)",
        "((p.month - 6)",
    ),
    (
        "test_fy_half_labels",
        "1 if p.month >= 7 else 2",
        "1 if p.month > 7 else 2",
    ),
    (
        "test_fy_month_range_covers_july_to_june",
        "periods=12",
        "periods=11",
    ),
];

fn utc_date_from_unix_secs(secs: u64) -> String {
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

fn today_utc() -> Result<String> {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    Ok(utc_date_from_unix_secs(secs))
}

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "__pycache__" {
            continue;
        }
        let target = dst.join(&name);
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn classify_pytest(code: Option<i32>, output: &str, test: &str) -> Result<bool> {
    if code == Some(0) && output.contains("1 passed") {
        return Ok(false);
    }
    let failed_marker = format!("FAILED {TEST}::{test}");
    let test_prefix = format!("{TEST}:");
    let test_in = format!("in {test}");
    let has_location = output
        .lines()
        .any(|line| line.starts_with(&test_prefix) && line.contains(&test_in));
    let has_assert = output.lines().any(|line| {
        line.starts_with("E   assert ") || line.starts_with("E   AssertionError: assert ")
    });
    if code == Some(1)
        && output.contains(&failed_marker)
        && output.contains("1 failed")
        && has_location
        && has_assert
        && !output.contains("ERROR ")
    {
        return Ok(true);
    }
    let tail: String = output
        .chars()
        .rev()
        .take(1200)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    Err(format!("No verified result for {test}\n{tail}").into())
}

fn run_case(root: &Path, python: &Path, test: &str) -> Result<bool> {
    let mut cmd = Command::new(python);
    cmd.args(["-B", "-m", "pytest", "-q", "--tb=short"])
        .current_dir(root)
        .env("PYTEST_ADDOPTS", format!("{TEST}::{test}"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(bin_dir) = python.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        cmd.env("PATH", bin_dir);
    }
    let mut child = cmd.spawn()?;
    let mut stdout_pipe = child.stdout.take().ok_or("missing stdout pipe")?;
    let mut stderr_pipe = child.stderr.take().ok_or("missing stderr pipe")?;
    let out_reader = thread::spawn(move || {
        let mut buf = String::new();
        let _ = stdout_pipe.read_to_string(&mut buf);
        buf
    });
    let err_reader = thread::spawn(move || {
        let mut buf = String::new();
        let _ = stderr_pipe.read_to_string(&mut buf);
        buf
    });
    let start = Instant::now();
    let status = loop {
        if let Some(done) = child.try_wait()? {
            break done;
        }
        if start.elapsed() >= TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Timed out running {test}").into());
        }
        thread::sleep(Duration::from_millis(50));
    };
    let stdout = out_reader.join().unwrap_or_default();
    let _stderr = err_reader.join().unwrap_or_default();
    classify_pytest(status.code(), &stdout, test)
}

fn measure(python: &Path) -> Result<Vec<(&'static str, bool)>> {
    let source = fs::read_to_string(SOURCE)?;
    let temp = TempDir::new()?;
    let root = temp.path();
    copy_tree(Path::new("pyfpa"), &root.join("pyfpa"))?;
    fs::create_dir_all(root.join("tests"))?;
    fs::copy(TEST, root.join(TEST))?;
    let mut results = Vec::with_capacity(CASES.len());
    for (test, old, new) in CASES {
        if source.matches(old).count() != 1 {
            return Err(format!("Stale calendar case for {test}").into());
        }
        let target = root.join(SOURCE);
        fs::write(&target, &source)?;
        if run_case(root, python, test)? {
            return Err(format!("Baseline failed for {test}").into());
        }
        fs::write(&target, source.replacen(old, new, 1))?;
        results.push((test, run_case(root, python, test)?));
    }
    Ok(results)
}

fn render_report(results: &[(&str, bool)], revision: &str, date: &str) -> Result<(String, String)> {
    let expected: Vec<&str> = CASES.iter().map(|(name, _, _)| *name).collect();
    let actual: Vec<&str> = results.iter().map(|(name, _)| *name).collect();
    if actual != expected {
        return Err("Incomplete calendar results".into());
    }
    let count = results.iter().filter(|(_, caught)| *caught).count();
    let score = format!("{:.1}%", 100.0 * (count as f64) / (results.len() as f64));
    let badge = json!({
        "schemaVersion": 1,
        "label": "Mutation score (AU calendar cases)",
        "message": format!("{score} · {date}"),
        "color": "005EB8",
        "labelColor": "000000",
        "style": "flat",
    });
    let mut lines = vec![
        "# Australian calendar mutation cases".to_owned(),
        format!(
            "{date} UTC · [Commit {revision}]\
             (https://github.com/ryanduguid/OzFPA/commit/{revision})"
        ),
        format!(
            "**{score}** · {count} of {} named changes caught in {SOURCE}.",
            results.len()
        ),
        "Each case uses one baseline and one changed copy with the same pytest test.".to_owned(),
        String::new(),
    ];
    for (name, caught) in results {
        lines.push(format!(
            "- {name} · {}",
            if *caught { "caught" } else { "missed" }
        ));
    }
    let report_md = format!("{}\n", lines.join("\n"));
    let badge_json = format!("{}\n", serde_json::to_string(&badge)?);
    Ok((report_md, badge_json))
}

fn write_outputs(output: &Path, report_md: &str, badge_json: &str) -> Result<()> {
    fs::create_dir(output)?;
    fs::write(output.join("report.md"), report_md)?;
    fs::write(output.join("badge.json"), badge_json)?;
    Ok(())
}

fn normalise_python_path(raw: PathBuf) -> Result<PathBuf> {
    if raw.components().count() > 1 {
        return Ok(std::path::absolute(&raw)?);
    }
    Ok(raw)
}

fn resolve_python() -> Result<PathBuf> {
    if let Some(arg) = env::args_os().nth(1) {
        return normalise_python_path(PathBuf::from(arg));
    }
    for candidate in [".venv/bin/python", ".venv/Scripts/python.exe"] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return normalise_python_path(path);
        }
    }
    Ok(PathBuf::from("python3"))
}

fn run() -> Result<()> {
    let revision = env::var("GITHUB_SHA")?;
    let python = resolve_python()?;
    let results = measure(&python)?;
    let (report_md, badge_json) = render_report(&results, &revision, &today_utc()?)?;
    write_outputs(Path::new("mutation-summary"), &report_md, &badge_json)?;
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("mutation-score: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_date_formats_known_epochs() {
        assert_eq!(utc_date_from_unix_secs(0), "1970-01-01");
        assert_eq!(utc_date_from_unix_secs(1_797_552_000), "2026-12-18");
    }

    #[test]
    fn classifies_pass_caught_and_invalid_pytest_outputs() {
        assert!(
            !classify_pytest(Some(0), ".\n1 passed in 0.05s\n", "test_fy_year_boundary")
                .expect("passing pytest output")
        );
        let caught = concat!(
            "FAILED tests/test_au_calendar.py::test_fy_year_boundary\n",
            "tests/test_au_calendar.py:24: in test_fy_year_boundary\n",
            "E   assert 2026 == 2027\n",
            "1 failed in 0.05s\n",
        );
        assert!(
            classify_pytest(Some(1), caught, "test_fy_year_boundary")
                .expect("caught mutation output")
        );
        let errored = format!("{caught}ERROR collecting tests\n");
        assert!(classify_pytest(Some(1), &errored, "test_fy_year_boundary").is_err());
        assert!(classify_pytest(Some(2), "internal error", "test_fy_year_boundary").is_err());
    }

    #[test]
    fn renders_exact_markdown_and_badge_json() {
        let results = [
            ("test_fy_year_boundary", true),
            ("test_fy_quarter_labels_track_july_start", true),
            ("test_fy_half_labels", false),
            ("test_fy_month_range_covers_july_to_june", true),
        ];
        let (md, badge) = render_report(&results, "deadbeef", "2026-12-18").expect("render report");
        assert!(md.contains("**75.0%** · 3 of 4 named changes caught in pyfpa/au/calendar.py."));
        assert!(md.contains("- test_fy_half_labels · missed\n"));
        assert!(badge.contains("\"message\":\"75.0% · 2026-12-18\""));
        assert!(render_report(&results[..2], "deadbeef", "2026-12-18").is_err());
    }

    #[test]
    fn write_outputs_creates_files_and_refuses_existing_directory() {
        let dir = TempDir::new().expect("tempdir");
        let out = dir.path().join("summary");
        write_outputs(&out, "# report\n", "{}\n").expect("write outputs");
        assert_eq!(
            fs::read_to_string(out.join("report.md")).expect("read report"),
            "# report\n"
        );
        assert_eq!(
            fs::read_to_string(out.join("badge.json")).expect("read badge"),
            "{}\n"
        );
        assert!(write_outputs(&out, "# report\n", "{}\n").is_err());
    }

    #[test]
    fn normalises_relative_python_paths_and_preserves_bare_commands() {
        let relative = normalise_python_path(PathBuf::from(".venv/bin/python"))
            .expect("normalise relative path");
        assert!(relative.is_absolute());
        assert!(relative.ends_with(Path::new(".venv").join("bin").join("python")));

        let bare = normalise_python_path(PathBuf::from("python3")).expect("normalise bare command");
        assert_eq!(bare, PathBuf::from("python3"));
        assert!(
            bare.parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .is_none()
        );
    }
}
