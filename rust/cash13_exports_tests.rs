use std::{fs, sync::Barrier, thread};

use super::*;

fn options(balance_sheet: &Path) -> Cash13ExportOptions<'_> {
    Cash13ExportOptions {
        balance_sheet,
        balance_sheet_date: NaiveDate::from_ymd_opt(2026, 12, 31),
        bank_accounts: &["090"],
        window_start: NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(),
        receivables: None,
        payables: None,
        bas_accounts: &[],
        weeks: 13,
    }
}

#[test]
fn opening_cash_requires_the_day_before_the_window_and_records_its_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("balance.csv");
    let leap_day = NaiveDate::from_ymd_opt(2024, 2, 29).unwrap();
    let import = |balance_sheet_date| {
        cash13_config_from_exports(Cash13ExportOptions {
            window_start: leap_day.succ_opt().unwrap(),
            balance_sheet_date,
            ..options(&path)
        })
    };
    fs::write(&path, "Code,Account,Amount\n090,Bank,7\n").unwrap();
    assert!(
        import(None)
            .unwrap_err()
            .contains("give balance_sheet_date")
    );
    assert!(
        import(leap_day.pred_opt())
            .unwrap_err()
            .contains("needs balances as at 2024-02-29")
    );
    assert_eq!(
        import(Some(leap_day)).unwrap().receipt.assumptions[0],
        "Opening cash is the balance sheet total of 090 as at 2024-02-29 (supplied as balance_sheet_date; the export prints no date), the day before window_start."
    );

    for (heading, reason) in [
        ("2024", "a period rather than a day"),
        ("Feb 2024", "a period rather than a day"),
        ("29 Feb 2023", "which is not a date"),
        ("1 Jan 0000", "which is not a date"),
        ("28 Feb 2024", "conflicts with the balance sheet export"),
    ] {
        fs::write(&path, format!("Account,{heading}\nBank (090),7\n")).unwrap();
        let error = import(Some(leap_day)).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
    fs::write(
        &path,
        "Balance Sheet,AS AT 29 February 2024\nAccount,29 fEB 2024,28 Feb 2024\nBank (090),7,14\n",
    )
    .unwrap();
    for supplied in [None, Some(leap_day)] {
        let receipt = import(supplied).unwrap().receipt;
        assert_eq!(receipt.opening_cash, 7.0);
        assert_eq!(
            receipt.assumptions[0],
            "Opening cash is the balance sheet total of 090 as at 2024-02-29 (the date the export prints), the day before window_start."
        );
    }
}

#[test]
fn report_uses_first_period_and_rolls_both_sides_of_bas() {
    let dir = tempfile::tempdir().unwrap();
    let balance = dir.path().join("balance.csv");
    fs::write(
        &balance,
        concat!(
            "Balance Sheet\r\n,Account,31 December 2026,December 2025\r\n",
            "Bank,,,\r\n,Operating Cash (090),100.25,1000\r\n",
            "Total Bank,,100.25,1000\r\n",
            "Current Liabilities,,,\r\n,GST (820),25.0,600\r\n",
            ",PAYG (826),-10.0,800\r\n",
            "Total Current Liabilities,,15,1400\r\nNet Assets,,85.25,-400\r\n",
        ),
    )
    .unwrap();
    for (key, payable, closing) in [("820", 25.0, 75.25), ("826", -10.0, 110.25)] {
        let import = cash13_config_from_exports(Cash13ExportOptions {
            bas_accounts: &[key],
            ..options(&balance)
        })
        .unwrap();
        let bas = import.receipt().bas.as_ref().unwrap();
        assert_eq!(bas.due_date, NaiveDate::from_ymd_opt(2027, 3, 2).unwrap());
        assert_eq!((bas.amount, bas.week), (payable, Some(9)));
        let config = dir.path().join(format!("{key}.yaml"));
        import.write_config(&config).unwrap();
        let generated = crate::cash13(&fs::read_to_string(config).unwrap(), None).unwrap();
        assert_eq!(generated.scenarios[0].ending_cash, closing);
    }
}

#[test]
fn one_writer_can_claim_a_new_config() {
    let dir = tempfile::tempdir().unwrap();
    let balance = dir.path().join("balance.csv");
    fs::write(
        &balance,
        "Code,Account,Amount\n090,Bank,10\n091,Reserve,20\n",
    )
    .unwrap();
    let target = dir.path().join("forecast.yaml");
    let first = cash13_config_from_exports(options(&balance)).unwrap();
    let second = cash13_config_from_exports(Cash13ExportOptions {
        bank_accounts: &["091"],
        ..options(&balance)
    })
    .unwrap();
    let ready = Barrier::new(2);
    let write = |export: &Cash13Export| {
        ready.wait();
        export.write_config(&target)
    };
    let (left, right) = thread::scope(|scope| {
        let left = scope.spawn(|| write(&first));
        let right = scope.spawn(|| write(&second));
        (left.join().unwrap(), right.join().unwrap())
    });
    assert_ne!(left.is_ok(), right.is_ok());
    let data = fs::read_to_string(&target).unwrap();
    let parsed: Config = crate::inputs::parse(&data).unwrap();
    assert_eq!(parsed.opening_cash, if left.is_ok() { 10.0 } else { 20.0 });
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn refuses_a_receipt_overflow_before_returning_a_config() {
    let dir = tempfile::tempdir().unwrap();
    let balance = dir.path().join("balance.csv");
    let receivables = dir.path().join("receivables.csv");
    fs::write(&balance, "Code,Account,Amount\n090,Bank,1\n").unwrap();
    fs::write(
        &receivables,
        concat!(
            "Contact,Invoice,Due Date,Amount Due\n",
            "A,1,2027-01-03,1e308\nB,2,2027-01-05,1e308\n",
        ),
    )
    .unwrap();
    let failure = cash13_config_from_exports(Cash13ExportOptions {
        receivables: Some(&receivables),
        ..options(&balance)
    })
    .unwrap_err();
    assert_eq!(failure, "receipts total must be finite");
}
