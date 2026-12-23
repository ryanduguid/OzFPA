use std::{fs, path::Path, thread};

use au_fpa_pack::{DriverSeries, SkipReason, SkippedObservation, rba_series};
use indexmap::IndexMap;
use jiff::civil::Date;

fn edge_series() -> DriverSeries {
    let retrieved = Date::new(2026, 8, 28).unwrap();
    let table = "Title,Cash Rate Target\nSeries ID,FIRMMCRTD";
    let mut series = rba_series("cash_rate_target", table, retrieved).unwrap();
    series.units = "\u{e9} \"q\" \\ \n\u{7f} \u{1f600}".into();
    series.data = IndexMap::from([
        ("2026-01".into(), 1e-5),
        ("2026-02".into(), 1e16),
        ("2026-03".into(), -0.0),
        ("2026-04".into(), 3.0),
    ]);
    series
}

#[test]
fn snapshots_have_python_json_bytes() {
    let root = tempfile::tempdir().unwrap();
    let path = edge_series().save_snapshot(root.path()).unwrap();
    assert_eq!(
        path,
        root.path().join("rba_cash_rate_target_2026-08-28.json")
    );
    let expected = r#"{
  "name": "cash_rate_target",
  "source": "rba",
  "source_url": "https://www.rba.gov.au/statistics/tables/csv/f1-data.csv",
  "series_id": "FIRMMCRTD",
  "retrieved": "2026-08-28",
  "units": "\u00e9 \"q\" \\ \n\u007f \ud83d\ude00",
  "base_period": "",
  "frequency": "M",
  "dimensions": {},
  "data": {
    "2026-01": 1e-05,
    "2026-02": 1e+16,
    "2026-03": -0.0,
    "2026-04": 3.0
  },
  "skipped_observations": []
}"#;
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    let loaded = DriverSeries::load_snapshot(&path).unwrap();
    assert_eq!(loaded, edge_series());
    assert!(loaded.data["2026-03"].is_sign_negative());
    let mut nested = edge_series();
    nested.dimensions.insert("REGION".into(), "AUS".into());
    let skipped = SkippedObservation {
        period: "Q5".into(),
        reason: SkipReason::InvalidPeriod,
    };
    nested.skipped_observations.push(skipped);
    let text = fs::read_to_string(nested.save_snapshot(root.path()).unwrap()).unwrap();
    assert!(text.contains("\"dimensions\": {\n    \"REGION\": \"AUS\"\n  },"));
    let tail =
        "[\n    {\n      \"period\": \"Q5\",\n      \"reason\": \"invalid period\"\n    }\n  ]\n}";
    assert!(text.ends_with(tail), "{text}");
}

#[test]
fn concurrent_snapshots_never_overwrite() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("nested").join("snapshots");
    let original = edge_series();
    let first = original.save_snapshot(&dir).unwrap();
    thread::scope(|scope| {
        for value in 1..=8 {
            let (dir, mut copy) = (&dir, original.clone());
            scope.spawn(move || {
                copy.data.insert("2026-07".into(), f64::from(value));
                let path = copy.save_snapshot(dir).unwrap();
                assert_eq!(DriverSeries::load_snapshot(&path).unwrap(), copy);
            });
        }
    });
    assert_eq!(DriverSeries::load_snapshot(&first).unwrap(), original);
    assert_eq!(dir.read_dir().unwrap().count(), 9);
    for counter in 1..=8 {
        let name = format!("rba_cash_rate_target_2026-08-28_{counter}.json");
        assert!(dir.join(name).is_file());
    }
}

#[test]
fn invalid_snapshots_create_nothing() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("unused");
    for (source, name, value) in [
        ("rba", "../outside", 1.),
        ("C:escape", "test", 1.),
        ("rba", "", 1.),
        ("", "test", 1.),
        ("rba", "caf\u{e9}", 1.),
        ("rba", "te st", 1.),
        ("rba", "test", f64::NAN),
        ("rba", "test", f64::NEG_INFINITY),
    ] {
        let mut series = edge_series();
        (series.source, series.name) = (source.into(), name.into());
        series.data.insert("2026-05".into(), value);
        assert!(
            series.save_snapshot(&dir).is_err(),
            "{source} {name} {value}"
        );
    }
    let mut series = edge_series();
    // jiff::civil::Date represents years -9999..=9999; year 10000 cannot be constructed.
    series.retrieved = Date::new(0, 1, 1).unwrap();
    assert!(series.save_snapshot(&dir).is_err());
    assert!(Date::new(10_000, 1, 1).is_err());
    assert!(!dir.exists());
}

#[test]
fn a_file_name_the_system_refuses_is_reported() {
    let root = tempfile::tempdir().unwrap();
    let mut series = edge_series();
    series.name = "n".repeat(5_000);
    let error = series.save_snapshot(root.path()).unwrap_err();
    assert!(error.contains(&series.name), "{error}");
    assert_eq!(root.path().read_dir().unwrap().count(), 0);
}

const BASE: &str = r#""name":"wpi","source":"abs","source_url":"u","series_id":"WPI_H""#;

fn load(path: &Path, json: &str) -> Result<DriverSeries, String> {
    fs::write(path, json).unwrap();
    DriverSeries::load_snapshot(path)
}

fn load_data(path: &Path, data: &str) -> Result<DriverSeries, String> {
    load(
        path,
        &format!(r#"{{{BASE},"retrieved":"2026-01-01","data":{{{data}}}}}"#),
    )
}

#[test]
fn snapshot_values_load_exactly_from_their_json_numbers() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("input.json");
    let data =
        r#""a":-0,"b":4,"c":-0.0,"d":0.30000000000000004,"e":5e-324,"f":12345678901234567891"#;
    let loaded = load_data(&path, data).unwrap();
    let large: f64 = "12345678901234567891".parse().unwrap();
    let expected = [0., 4., -0., 0.1 + 0.2, 5e-324, large].map(f64::to_bits);
    assert!(
        loaded
            .data
            .values()
            .map(|value| value.to_bits())
            .eq(expected)
    );
    let huge = format!("1{}", "0".repeat(400));
    for value in [
        "1e309",
        "-1e400",
        &huge,
        "\"1\"",
        "null",
        "true",
        "[1]",
        "NaN",
        "-Infinity",
    ] {
        assert!(
            load_data(&path, &format!(r#""a":{value}"#)).is_err(),
            "{value}"
        );
    }
}

#[test]
fn loading_requires_provenance_and_strict_dates() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("input.json");
    let minimal = load(
        &path,
        &format!(r#"{{{BASE},"retrieved":"2026-01-01","extra":[1]}}"#),
    );
    let minimal = minimal.unwrap();
    assert!(minimal.data.is_empty() && minimal.units.is_empty() && minimal.dimensions.is_empty());
    for retrieved in [
        "\"2026-1-1\"",
        "\"20260101\"",
        "\"2026-W01-1\"",
        "\"2026-02-30\"",
        "\"0000-01-01\"",
        "\"2026-01-01T00:00:00\"",
        "\" 2026-01-01\"",
        "1767225600",
        "null",
    ] {
        let json = format!(r#"{{{BASE},"retrieved":{retrieved}}}"#);
        assert!(load(&path, &json).is_err(), "{retrieved}");
    }
    let full = format!(r#"{BASE},"retrieved":"2026-01-01""#);
    for key in ["name", "source", "source_url", "series_id", "retrieved"] {
        let fields: Vec<&str> = full
            .split(',')
            .filter(|f| !f.starts_with(&format!("\"{key}\"")))
            .collect();
        let message = load(&path, &format!("{{{}}}", fields.join(","))).unwrap_err();
        assert!(
            message.contains(&format!("missing field `{key}`")),
            "{message}"
        );
    }
    assert!(DriverSeries::load_snapshot(&root.path().join("absent.json")).is_err());
    // Python reads objects only; serde would also take fields by position.
    let skipped = |entry| format!(r#"{{{full},"skipped_observations":[{entry}]}}"#);
    assert!(load(&path, &skipped(r#"["2026-01","missing value"]"#)).is_err());
    let entry = r#"{"period":"2026-01","reason":"missing value"}"#;
    assert_eq!(
        load(&path, &skipped(entry))
            .unwrap()
            .skipped_observations
            .len(),
        1
    );
    let positional = r#"["wpi","abs","u","WPI_H","2026-01-01","","",{},{},[]]"#;
    assert!(load(&path, positional).is_err());
}

#[test]
fn loading_refuses_what_python_or_serde_json_refuses_anywhere_in_the_file() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("input.json");
    let entry = |reason| format!(r#""skipped_observations":[{{"period":"p","reason":{reason}}}]"#);
    let digits = format!(r#""extra":{}"#, "1".repeat(5000));
    let deep = format!(r#""extra":{}{}"#, "[".repeat(200), "]".repeat(200));
    let with = |extra: &str| format!(r#"{{{BASE},"retrieved":"2026-01-01",{extra}}}"#);
    for extra in [
        entry(r#"{"invalid value":null}"#).as_str(),
        &entry(r#""other""#),
        &digits,
        r#""extra":"\ud800""#,
        r#""extra":NaN"#,
        &deep,
        r#""name":"twi""#,
        r#""units":null"#,
        r#""dimensions":[]"#,
        r#""dimensions":{"REGION":1}"#,
    ] {
        assert!(load(&path, &with(extra)).is_err(), "{extra:.80}");
    }
    let valid = format!(
        r#"{},"extra":[1.7976931348623158e308,"\ud83d\ude00"]"#,
        entry(r#""invalid value""#)
    );
    let loaded = load(&path, &with(&valid)).unwrap();
    // serde_json allows 127 nested containers, the snapshot object included.
    for (levels, accepted) in [(126, true), (127, false)] {
        let nested = format!(r#""extra":{}{}"#, "[".repeat(levels), "]".repeat(levels));
        assert_eq!(load(&path, &with(&nested)).is_ok(), accepted, "{levels}");
    }
    // Ignored values are checked below the first level, in keys and in objects.
    let objects = format!(r#""extra":{}1{}"#, r#"{"a":"#.repeat(127), "}".repeat(127));
    for extra in [r#""extra":[-1e999]"#, r#""extra":{"\ud800":1}"#, &objects] {
        assert!(load(&path, &with(extra)).is_err(), "{extra}");
    }
    assert_eq!(
        loaded.skipped_observations[0].reason,
        SkipReason::InvalidValue
    );
}
