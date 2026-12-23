use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use au_fpa_pack::{abs_series, rba_series};
use indexmap::IndexMap;
use jiff::civil::Date;

const RBA: &str = "Title,Cash Rate Target\nSeries ID,FIRMMCRTD\n27-Feb-2026,3.85\n";
const ABS: &str = "TIME_PERIOD,REGION,OBS_VALUE\n2026-Q1,AUS,4.0\n2026-Q2,NSW,3.0\n";

fn folder() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("f1.csv"), RBA).unwrap();
    fs::write(folder.path().join("wpi.csv"), ABS).unwrap();
    folder
}

fn run(folder: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
        .current_dir(folder)
        .arg("driver-snapshot")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn the_command_saves_the_snapshot_the_library_writes() {
    let folder = folder();
    let day = Date::new(2026, 8, 28).unwrap();
    let library = folder.path().join("library");
    let region = IndexMap::from([("REGION".into(), "NSW".into())]);
    let rba = rba_series("cash_rate_target", RBA, day).unwrap();
    let abs = abs_series("wpi", ABS, day, &region).unwrap();
    let cases = [
        (
            &["rba", "cash_rate_target", "f1.csv", "2026-08-28", "out"][..],
            rba.save_snapshot(&library).unwrap(),
        ),
        (
            &["abs", "wpi", "wpi.csv", "2026-08-28", "out", "REGION=NSW"],
            abs.save_snapshot(&library).unwrap(),
        ),
    ];
    for (args, expected) in &cases {
        let output = run(folder.path(), args);
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        let saved = Path::new("out").join(expected.file_name().unwrap());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{}\n", saved.display())
        );
        assert_eq!(
            fs::read(folder.path().join(saved)).unwrap(),
            fs::read(expected).unwrap()
        );
    }
    let again = String::from_utf8(run(folder.path(), cases[0].0).stdout).unwrap();
    assert!(again.ends_with("rba_cash_rate_target_2026-08-28_1.json\n"));
}

#[test]
fn the_command_refuses_without_writing() {
    let folder = folder();
    let usage = "Usage: au-fpa-pack";
    let rba = ["rba", "cash_rate_target", "f1.csv", "2026-08-28", "out"];
    let abs = ["abs", "wpi", "wpi.csv", "2026-08-28", "out"];
    let none = ["none.csv", "2026-08-28", "out"];
    let with = |base: &[&'static str], extra: &[&'static str]| [base, extra].concat();
    // The source and pairs are checked before the date, and the date before the file.
    for (args, message) in [
        (rba[..4].to_vec(), usage),
        (with(&with(&rba[..2], &none), &["REGION=NSW"]), usage),
        (with(&["tga", "twi"], &none), usage),
        (with(&with(&abs[..2], &none), &["REGION"]), usage),
        (
            with(&rba[..2], &["none.csv", "2026-8-28", "out"]),
            "retrieved date must be YYYY-MM-DD, not '2026-8-28'",
        ),
        (
            with(&abs[..3], &["2026-8-28", "out", "REGION=NSW", "REGION=AUS"]),
            "dimension 'REGION' is given twice",
        ),
        (abs.to_vec(), "ambiguous ABS dimensions"),
        (with(&abs, &["REGION=AUS=X"]), "no ABS observations match"),
        (
            with(&rba[..2], &["none.csv", "+2026-08-28", "out"]),
            "retrieved date must be YYYY-MM-DD, not '+2026-08-28'",
        ),
        (
            with(&rba[..2], &["none.csv", "-2026-02-29", "out"]),
            "retrieved date must be YYYY-MM-DD, not '-2026-02-29'",
        ),
        (
            with(&rba[..3], &["0000-01-01", "out"]),
            "snapshot retrieved year must be 1 to 9999",
        ),
        (
            with(&rba[..3], &["-2026-01-01", "out"]),
            "snapshot retrieved year must be 1 to 9999",
        ),
        (
            with(&rba[..3], &["+12026-01-01", "out"]),
            "snapshot retrieved year must be 1 to 9999",
        ),
        (
            with(&rba[..2], &["none.csv", "-2026-01-01", "out"]),
            "none.csv",
        ),
        (
            with(&["rba", "twi"], &rba[2..]),
            "series id FXRTWI not present",
        ),
        (with(&rba[..2], &none), "none.csv"),
    ] {
        let output = run(folder.path(), &args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.starts_with(message), "{args:?}: {error}");
        assert!(!folder.path().join("out").exists(), "{args:?}");
    }
}
