use super::*;
use std::io::Write;

#[test]
fn empty_required_parts_leave_prior_output_intact() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("forecast.xlsx");
    let staged = directory.path().join("incomplete.xlsx");
    fs::write(&target, b"prior workbook").unwrap();
    for part in [
        "xl/worksheets/sheet1.xml",
        "xl/workbook.xml",
        "xl/styles.xml",
        "[Content_Types].xml",
        "_rels/.rels",
        "xl/_rels/workbook.xml.rels",
    ] {
        let mut workbook = Workbook::new();
        workbook.add_worksheet();
        crate::workbook_tests::edit_part(workbook, &staged, part, |_| Some(String::new()));
        let result = publish(&target, &[], 1, true, |file| {
            io::copy(&mut File::open(&staged)?, file)?;
            Ok(())
        });
        assert_eq!(
            result.unwrap_err().to_string(),
            format!("empty workbook part: {part}")
        );
        assert_eq!(fs::read(&target).unwrap(), b"prior workbook");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }
}

#[test]
fn ordinary_missing_output_paths_preserve_their_filename() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    assert_eq!(
        destination(&root.join("new.xlsx")).unwrap(),
        root.join("new.xlsx")
    );
    let intended = root.join("month").join("forecast.xlsx");
    assert_eq!(
        destination_with_missing_parents(&intended).unwrap(),
        intended
    );
    assert!(!root.join("month").exists());
    let config = root.join("plan.yaml");
    fs::write(&config, include_str!("model.yaml")).unwrap();
    let wrong = root.join("statement.csv");
    assert!(
        model_export(&config, &wrong, false)
            .unwrap_err()
            .contains(".xlsx output path")
    );
    assert!(!wrong.exists());
    let occupied = root.join("occupied.xlsx");
    fs::create_dir(&occupied).unwrap();
    assert!(
        model_export(&config, &occupied, false)
            .unwrap_err()
            .contains("occupied.xlsx is not a regular file; choose another output path")
    );
    assert!(occupied.is_dir());
}

#[test]
#[cfg(unix)]
fn unresolved_workbook_parent_can_be_a_link_to_a_future_folder() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    std::os::unix::fs::symlink("next", root.join("monthly")).unwrap();
    let path = root.join("monthly").join("plan.xlsx");
    assert_eq!(
        destination_with_missing_parents(&path).unwrap(),
        root.join("next").join("plan.xlsx")
    );
    assert!(!root.join("next").exists());
}

#[test]
fn modification_dates_include_both_sides_of_the_epoch() {
    let second = std::time::Duration::from_secs(1);
    let epoch = SystemTime::UNIX_EPOCH;
    for time in [epoch - second, epoch, epoch + second] {
        let utc = Timestamp::try_from(time).unwrap();
        assert_eq!(
            local_date(time).unwrap(),
            utc.to_zoned_datetime(TimeZone::system()).date()
        );
    }
}

#[test]
fn incomplete_workbook_leaves_existing_destination_and_link_intact() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("forecast.xlsx");
    let hardlink = directory.path().join("prior.xlsx");
    fs::write(&target, b"prior workbook").unwrap();
    fs::hard_link(&target, &hardlink).unwrap();
    let prior = fs::metadata(&target).unwrap().permissions();
    for fail_writer in [false, true] {
        let result = publish(&target, &[], 3, true, |file| {
            file.write_all(b"partial output")?;
            if fail_writer {
                return Err(io::Error::other("final write failed").into());
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&target).unwrap(), b"prior workbook");
        assert_eq!(fs::metadata(&target).unwrap().permissions(), prior);
        assert!(same_file::is_same_file(&target, &hardlink).unwrap());
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }
}

#[test]
fn a_file_created_after_staging_is_kept_without_overwrite() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("forecast.xlsx");
    let mut workbook = Workbook::new();
    workbook.add_worksheet();
    let result = publish(&target, &[], 1, false, |file| {
        workbook.save_to_writer(file)?;
        fs::write(&target, b"another process")?;
        Ok(())
    });
    assert_eq!(
        result.unwrap_err().to_string(),
        "forecast.xlsx already exists; pass --overwrite to replace it"
    );
    assert_eq!(fs::read(&target).unwrap(), b"another process");
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

// The existence check follows links, so only publication meets a dangling one.
#[cfg(unix)]
#[test]
fn a_dangling_link_created_after_staging_is_kept_without_overwrite() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("forecast.xlsx");
    let prior = directory.path().join("prior.xlsx");
    fs::write(&prior, b"prior workbook").unwrap();
    let mut workbook = Workbook::new();
    workbook.add_worksheet();
    let result = publish(&target, &[], 1, false, |file| {
        workbook.save_to_writer(file)?;
        std::os::unix::fs::symlink("elsewhere.xlsx", &target)?;
        Ok(())
    });
    assert_eq!(
        result.unwrap_err().to_string(),
        "forecast.xlsx already exists; pass --overwrite to replace it"
    );
    assert_eq!(fs::read_link(&target).unwrap(), Path::new("elsewhere.xlsx"));
    assert_eq!(fs::read(&prior).unwrap(), b"prior workbook");
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
}

#[test]
fn missing_worksheet_keeps_previous_workbook() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("forecast.xlsx");
    fs::write(&target, b"prior workbook").unwrap();
    let mut workbook = Workbook::new();
    workbook.add_worksheet();

    let result = publish(&target, &[], 2, true, |file| {
        Ok(workbook.save_to_writer(file)?)
    });
    assert!(result.is_err());
    assert_eq!(fs::read(&target).unwrap(), b"prior workbook");
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn replaces_unreadable_regular_workbook_and_preserves_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("forecast.xlsx");
    let config = directory.path().join("config.yaml");
    fs::write(&target, b"prior workbook").unwrap();
    fs::write(&config, b"opening_cash: 500").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o000)).unwrap();
    let input = Handle::from_path(config).unwrap();
    let mut workbook = Workbook::new();
    workbook.add_worksheet();

    let inputs = [(&input, "would replace config")];
    save_workbook(&mut workbook, &target, &inputs, true).unwrap();
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0
    );
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(ZipArchive::new(File::open(target).unwrap()).is_ok());
}

#[test]
fn replacement_rechecks_scenario_identity_after_staging() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("forecast.xlsx");
    let config = directory.path().join("config.yaml");
    let scenarios = directory.path().join("scenarios.yaml");
    fs::write(&config, b"opening_cash: 500").unwrap();
    fs::write(&scenarios, b"scenarios: []").unwrap();
    let config_handle = Handle::from_path(&config).unwrap();
    let scenarios_handle = Handle::from_path(&scenarios).unwrap();
    let inputs = [
        (&config_handle, "would replace config"),
        (&scenarios_handle, "would replace scenarios"),
    ];
    let mut workbook = Workbook::new();
    workbook.add_worksheet();

    let result = publish(&target, &inputs, 1, true, |file| {
        workbook.save_to_writer(file)?;
        fs::hard_link(&scenarios, &target)?;
        Ok(())
    });
    assert_eq!(result.unwrap_err().to_string(), "would replace scenarios");
    assert!(same_file::is_same_file(&target, &scenarios).unwrap());
    assert_eq!(fs::read(&scenarios).unwrap(), b"scenarios: []");
    assert_eq!(fs::read(&config).unwrap(), b"opening_cash: 500");
}

#[test]
fn direct_yaml_export_shows_when_input_date_is_missing() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("forecast.xlsx");
    model_to_excel(include_str!("model.yaml"), &target, None).unwrap();
    let mut archive = ZipArchive::new(File::open(target).unwrap()).unwrap();
    let mut strings = String::new();
    archive
        .by_name("xl/sharedStrings.xml")
        .unwrap()
        .read_to_string(&mut strings)
        .unwrap();
    assert!(strings.contains(">not given<"));
}

#[test]
fn file_export_refuses_a_hard_link_to_the_input() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.yaml");
    let destination = directory.path().join("forecast.xlsx");
    let yaml = include_str!("model.yaml");
    fs::write(&config, yaml).unwrap();
    fs::hard_link(&config, &destination).unwrap();

    let error = model_export(&config, &destination, true).unwrap_err();
    assert!(error.contains("must not overwrite the source"));
    assert!(same_file::is_same_file(&config, &destination).unwrap());
    assert_eq!(fs::read_to_string(config).unwrap(), yaml);
}

#[test]
fn workbook_formula_limits_are_checked_before_replacement() {
    use serde_json::{Value, json};

    let directory = tempfile::tempdir().unwrap();
    let destination = directory.path().join("forecast.xlsx");
    fs::write(&destination, b"previous forecast").unwrap();
    let mut cfg: Value = yaml_serde::from_str(include_str!("model.yaml")).unwrap();
    cfg["horizon_months"] = json!(1);
    let debt: Vec<_> = (0..256).map(|n| json!({
            "name": format!("Facility {n}"), "kind": "loc", "opening_balance": 0, "annual_rate": 0
        })).collect();
    cfg["debt"] = json!(debt);
    assert!(
        model_to_excel(&cfg.to_string(), &destination, None)
            .unwrap_err()
            .contains("255 instruments")
    );
    assert_eq!(fs::read(&destination).unwrap(), b"previous forecast");
    cfg["debt"].as_array_mut().unwrap().pop();
    model_to_excel(&cfg.to_string(), &destination, None).unwrap();
    let after = fs::read(&destination).unwrap();

    let channel = cfg["channels"][0].clone();
    cfg["channels"] = json!(
        (0..500)
            .map(|n| {
                let mut channel = channel.clone();
                channel["name"] = json!(format!("Channel {n}"));
                channel["annual_revenue"] = json!(0);
                channel
            })
            .collect::<Vec<_>>()
    );
    assert!(
        model_to_excel(&cfg.to_string(), &destination, None)
            .unwrap_err()
            .contains("cogs formula")
    );
    assert_eq!(fs::read(&destination).unwrap(), after);
}

#[cfg(unix)]
#[test]
fn file_export_rejects_paths_that_cannot_be_written_to_the_receipt() {
    use std::{
        ffi::OsStr,
        os::unix::{ffi::OsStrExt, fs::symlink},
    };

    let directory = tempfile::tempdir().unwrap();
    let invalid_config = directory
        .path()
        .join(OsStr::from_bytes(b"config-\xff.yaml"));
    let invalid_target = directory
        .path()
        .join(OsStr::from_bytes(b"forecast-\xff.xlsx"));
    let config = directory.path().join("config.yaml");
    let target = directory.path().join("forecast.xlsx");
    let link = directory.path().join("linked.xlsx");
    let yaml = include_str!("model.yaml");
    fs::write(&invalid_config, yaml).unwrap();
    fs::write(&config, yaml).unwrap();
    fs::write(&target, b"previous forecast").unwrap();
    fs::write(&invalid_target, b"previous linked forecast").unwrap();
    symlink(&invalid_target, &link).unwrap();

    for (source, output) in [(&invalid_config, &target), (&config, &link)] {
        assert!(
            model_export(source, output, true)
                .unwrap_err()
                .contains("UTF-8 paths")
        );
    }
    assert_eq!(fs::read(&target).unwrap(), b"previous forecast");
    assert_eq!(
        fs::read(&invalid_target).unwrap(),
        b"previous linked forecast"
    );
    assert!(link.is_symlink());
}

#[test]
fn a_file_system_without_hard_links_is_named() {
    let error = explain_no_hard_links(io::Error::from_raw_os_error(1));
    let named = publish_error(Path::new("forecast.xlsx"), "--overwrite", error);
    assert!(
        named.starts_with("forecast.xlsx: this file system does not support hard links"),
        "{named}"
    );
    let taken = explain_no_hard_links(io::ErrorKind::AlreadyExists.into());
    assert_eq!(taken.kind(), io::ErrorKind::AlreadyExists);
}

#[cfg(windows)]
#[test]
fn a_workbook_open_in_another_program_is_kept_and_named_with_the_remedy() {
    use std::os::windows::fs::OpenOptionsExt;

    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("forecast.xlsx");
    fs::write(&target, b"previous forecast").unwrap();
    // Share reading and writing but not deletion, as Excel does.
    let open = File::options()
        .read(true)
        .share_mode(3)
        .open(&target)
        .unwrap();
    let error = model_to_excel(include_str!("model.yaml"), &target, None).unwrap_err();
    drop(open);
    assert_eq!(
        error,
        "forecast.xlsx: Access is denied. (os error 5) If the file is open in Excel or another program, close it and try again."
    );
    assert_eq!(fs::read(&target).unwrap(), b"previous forecast");
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn a_read_only_workbook_is_not_reported_as_open() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("forecast.xlsx");
    fs::write(&target, b"previous forecast").unwrap();
    let writable = fs::metadata(&target).unwrap().permissions();
    let mut read_only = writable.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&target, read_only).unwrap();
    // Another spelling of the name must not rename the file.
    let other_case = directory.path().join("FORECAST.xlsx");
    let error = model_to_excel(include_str!("model.yaml"), &other_case, None).unwrap_err();
    fs::set_permissions(&target, writable).unwrap();
    assert_eq!(error, "forecast.xlsx: Access is denied. (os error 5)");
    assert_eq!(fs::read(&target).unwrap(), b"previous forecast");
    let names: Vec<_> = fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["forecast.xlsx"]);
}
