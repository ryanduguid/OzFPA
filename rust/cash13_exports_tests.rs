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
        let bas: &crate::Cash13ExportBas = import.receipt().bas.as_ref().unwrap();
        assert_eq!(bas.quarter_end.to_string(), "2026-12-31");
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
fn opening_balances_cancel_exactly_before_forecast_window_checks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.csv");
    fs::write(&path, "Code,Account,Amount\n090,Bank,1e30\n090,Bank,50\n090,Bank,-1e30\n820,A,-1e30\n821,B,-12.50\n822,C,1e30\n").unwrap();
    for keys in [["820", "821", "822"], ["822", "821", "820"]] {
        for weeks in [1, 13] {
            for withholding in [false, true] {
                let mut tax = Cash13TaxOptions {
                    bas_cycle: Cycle::Monthly,
                    ..Default::default()
                };
                let mut input = Cash13ExportOptions {
                    weeks,
                    ..options(&path)
                };
                if withholding {
                    tax.paygw_accounts = keys.map(String::from).to_vec();
                    tax.paygw_withholder = Some(PaygWithholder::Medium);
                } else {
                    input.bas_accounts = &keys;
                }
                let export = cash13_config_from_exports_with_tax(input, &tax).unwrap();
                let receipt = export.receipt();
                assert_eq!(receipt.opening_cash, 50.0);
                let balance = if withholding {
                    receipt.paygw
                } else {
                    receipt.bas
                }
                .unwrap();
                assert_eq!(balance.amount, 12.5);
                assert_eq!(balance.week.is_some(), weeks == 13);
                assert_eq!(
                    receipt.disbursements.total,
                    if weeks == 13 { 12.5 } else { 0.0 }
                );
            }
        }
    }
}

#[test]
fn opening_tax_assumptions_cover_nil_refunds_and_later_settlements() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.csv");
    fs::write(&path, "Code,Account,Amount\n090,Bank,2000\n820,GST,-50\n826,PAYGW,-100\n827,Nil,0\n828,Credit,300\n829,High,-1e308\n830,Higher,-1e308\n").unwrap();
    let run = |keys: &[&str], tax: &Cash13TaxOptions, weeks: usize| {
        cash13_config_from_exports_with_tax(
            Cash13ExportOptions {
                bas_accounts: keys,
                weeks,
                ..options(&path)
            },
            tax,
        )
    };
    let mut tax = Cash13TaxOptions {
        paygw_withholder: Some(PaygWithholder::Medium),
        paygw_accounts: vec!["828".into()],
        ..Default::default()
    };
    assert!(
        run(&["Bank"], &tax, 13)
            .unwrap_err()
            .contains("both bank_accounts and bas_accounts")
    );
    let refund = run(&[], &tax, 13).unwrap();
    assert_eq!(refund.receipt().receipts.total, 300.0);
    assert!(refund.receipt().assumptions[5].contains("no opening BAS payment"));
    let late = run(&["820"], &tax, 1).unwrap();
    assert_eq!(late.receipt().paygw.as_ref().unwrap().week, None);
    assert_eq!(late.receipt().receipts.count, 0);
    assert!(late.receipt().assumptions[6].contains("after week 1"));
    tax.paygw_accounts = vec!["Bank".into()];
    assert!(
        run(&[], &tax, 1)
            .unwrap_err()
            .contains("both bank_accounts and paygw_accounts")
    );
    tax.paygw_accounts = vec!["827".into()];
    tax.bas_cycle = Cycle::Monthly;
    let nil = run(&["827", "820"], &tax, 13).unwrap_err();
    assert!(nil.contains("both bas_accounts and paygw_accounts"));
    let zero = run(&["820"], &tax, 13).unwrap();
    assert!(zero.receipt().assumptions[6].contains("no opening PAYG withholding"));
    tax.paygw_accounts = vec!["829".into(), "830".into()];
    assert!(
        run(&[], &tax, 1)
            .unwrap_err()
            .contains("PAYGW balance must be finite")
    );
    tax.paygw_accounts.clear();
    let monthly = run(&["827"], &tax, 1).unwrap();
    assert!(monthly.receipt().assumptions[5].contains("no monthly BAS"));
    assert!(
        run(&["829", "830"], &tax, 1)
            .unwrap_err()
            .contains("BAS balance must be finite")
    );
    let err = cash13_config_from_exports_with_tax(
        Cash13ExportOptions {
            balance_sheet_date: NaiveDate::from_ymd_opt(2026, 12, 29),
            window_start: NaiveDate::from_ymd_opt(2026, 12, 30).unwrap(),
            bas_accounts: &["820"],
            ..options(&path)
        },
        &tax,
    )
    .unwrap_err();
    assert!(err.contains("month end"));
}

#[test]
fn quarterly_channels_and_deferred_withholding_use_the_existing_calendar() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.csv");
    fs::write(
        &path,
        "Code,Account,Amount\n090,Bank,3000\n820,GST,-50\n826,PAYGW,-100\n",
    )
    .unwrap();
    for (channel, label) in [(Channel::Online, "online"), (Channel::Agent, "agent")] {
        let tax = Cash13TaxOptions {
            lodgment_channel: channel,
            paygw_withholder: Some(PaygWithholder::Small),
            deferred_bas_payer: true,
            paygw_accounts: vec!["826".into()],
            ..Default::default()
        };
        let result = cash13_config_from_exports_with_tax(
            Cash13ExportOptions {
                balance_sheet_date: NaiveDate::from_ymd_opt(2026, 9, 30),
                window_start: NaiveDate::from_ymd_opt(2026, 10, 1).unwrap(),
                bas_accounts: &["820"],
                ..options(&path)
            },
            &tax,
        )
        .unwrap();
        let receipt = result.receipt();
        assert_eq!(
            receipt.bas.as_ref().unwrap().due_date,
            receipt.paygw.as_ref().unwrap().due_date
        );
        assert!(receipt.assumptions[5].contains(&format!("its {label} lodgment due date")));
    }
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
