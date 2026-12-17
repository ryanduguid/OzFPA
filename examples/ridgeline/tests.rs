// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

use super::*;

#[test]
fn weekly_decisions_keep_the_dictionary_full_and_derive_the_briefing() {
    let cfg = load_cash13_config(BASE).unwrap();
    let mut pack = decisions(&cfg).unwrap();
    let expected = [
        (-146000., 16000., 0.),
        (-266000., -104000., -120000.),
        (-199200., -82800., -98800.),
        (-164000., -29000., -45000.),
    ];
    let rows = pack["scenarios"].as_array().unwrap();
    assert_eq!(rows.len(), expected.len());
    for (row, (minimum, end, change)) in rows.iter().zip(expected) {
        assert_eq!(row["min_cash"], minimum);
        assert_eq!(row["min_week"], 7);
        assert_eq!(row["first_negative_week"], 3);
        assert_eq!(row["ending_cash"], end);
        assert_eq!(row["ending_cash_change"], change);
        for name in row.as_object().unwrap().keys() {
            if !matches!(
                name.as_str(),
                "scenario" | "changed_assumptions" | "one_off_receipts_beyond_horizon"
            ) {
                assert!(pack["metrics"][name].is_object(), "{name}");
            }
        }
    }
    assert!(pack["metrics"]["ending_cash_dec"].is_null());
    assert_eq!(
        pack["metrics"]["ending_cash"]["unit"],
        "model currency units"
    );
    assert_eq!(rows[0]["negative_weeks"], json!([3, 6, 7, 8, 11]));
    assert_eq!(
        rows[1]["one_off_receipts_beyond_horizon"],
        json!([{"name":"Wholesale AR collection","amount":120000.0,"week":14}])
    );
    pack["scenarios"][1]["min_cash"] = json!(-123456.);
    pack["scenarios"][1]["first_negative_week"] = json!(4);
    pack["scenarios"][0]["first_negative_week"] = Value::Null;
    let notes = briefing::decisions(&pack);
    assert!(notes.contains("-123,456.00"));
    assert!(!notes.contains("-266,000.00"));
    assert!(notes.contains("First forecast week with negative ending cash: 4."));
    assert!(notes.contains("does not cross below zero"));
    assert!(notes.contains("beyond the horizon; it is not cancelled"));
    assert!(notes.contains("every two weeks"));
    assert!(notes.contains("80%"));
}

#[test]
fn grid_reproduces_the_worked_example_and_recalculates_every_buffer() {
    let cfg = load_cash13_config(BASE).unwrap();
    let pack = liquidity(&cfg, 0.).unwrap();
    let expected: Value = serde_json::from_str(include_str!("output/liquidity.json")).unwrap();
    assert_eq!(pack, expected);
    assert_eq!(
        briefing::liquidity(&pack),
        include_str!("output/liquidity.md").replace("\r\n", "\n")
    );
    let buffers = [
        146000., 164000., 146000., 164000., 146000., 164000., 208000., 217000., 266000., 284000.,
        266000., 284000.,
    ];
    let nonzero = liquidity(&cfg, 0.25).unwrap();
    let cells = nonzero["cells"].as_array().unwrap();
    assert_eq!(cells.len(), 12);
    for (i, cell) in cells.iter().enumerate() {
        assert_eq!(cell["delay_weeks"], i / 2);
        assert_eq!(cell["hiring_package"], i % 2 == 1);
        assert_eq!(cell["additional_opening_buffer"], buffers[i] + 0.25);
        assert_eq!(cell["buffered"]["min_cash"], 0.25);
        assert!(cell["buffered"]["first_negative_week"].is_null());
        assert_eq!(
            cell["one_off_receipts_beyond_horizon"]
                .as_array()
                .unwrap()
                .len(),
            usize::from(i >= 10)
        );
    }
    let mut altered = pack;
    altered["cells"][11]["one_off_receipts_beyond_horizon"][0]["week"] = json!(15);
    assert!(briefing::liquidity(&altered).contains("week 15"));
}

#[test]
fn absolute_and_relative_destinations_are_exclusive() {
    let root = tempfile::tempdir_in(env::current_dir().unwrap()).unwrap();
    let local = Path::new(root.path().file_name().unwrap());
    for command in ["decisions", "liquidity"] {
        for (parent, variant) in [(root.path(), "absolute"), (local, "relative")] {
            let folder = parent.join(command).join(variant);
            let args = [
                OsString::from(command),
                "--output".into(),
                folder.clone().into_os_string(),
            ];
            run(&args).unwrap();
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
            let json = folder.join(format!("{command}.json"));
            let md = folder.join(format!("{command}.md"));
            let report = fs::read(&json).unwrap();
            assert!(md.is_file());
            fs::write(&md, "retain").unwrap();
            assert!(run(&args).is_err());
            assert_eq!(fs::read_to_string(&md).unwrap(), "retain");
            assert_eq!(fs::read(&json).unwrap(), report);
            assert!(
                run(&[
                    command.into(),
                    "--output".into(),
                    md.clone().into_os_string()
                ])
                .is_err()
            );
            assert_eq!(fs::read_to_string(&md).unwrap(), "retain");
        }
    }
}

#[test]
fn invalid_options_leave_no_output() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("report");
    for invalid in [
        "",
        "decisions",
        "liquidity",
        "decisions --output",
        "liquidity --floor 0",
        "other --output DIR",
        "liquidity --floor NaN --output DIR",
        "liquidity --floor inf --output DIR",
        "liquidity --floor -inf --output DIR",
        "liquidity --floor true --output DIR",
        "decisions --output DIR --floor -1",
        "decisions --output DIR --output DIR",
        "liquidity --output DIR --floor 1 --floor 2",
        "liquidity --delays 0 --output DIR",
    ] {
        let args: Vec<_> = invalid
            .split_whitespace()
            .map(|s| {
                if s == "DIR" {
                    output.as_os_str().to_owned()
                } else {
                    s.into()
                }
            })
            .collect();
        assert!(run(&args).is_err(), "{invalid}");
        assert!(!output.exists());
    }
    run(&[
        "liquidity".into(),
        "--floor".into(),
        "-146000".into(),
        "--output".into(),
        output.clone().into_os_string(),
    ])
    .unwrap();
    let report: Value =
        serde_json::from_slice(&fs::read(output.join("liquidity.json")).unwrap()).unwrap();
    assert_eq!(report["cells"][0]["additional_opening_buffer"], 0.);
}
