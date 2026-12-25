use std::{fs, sync::Barrier, thread};

use super::*;
use jiff::ToSpan;
use serde_json::{Value, json};

fn scheduled(
    start: &str,
    weeks: usize,
    payroll: Value,
    loans: Value,
    tax: &Cash13TaxOptions,
) -> Result<Cash13TaxExport, String> {
    let start: Date = start.parse().unwrap();
    let inputs = Supplements {
        payroll: if payroll.is_null() {
            None
        } else {
            Some(serde_json::from_value(payroll).map_err(|e| e.to_string())?)
        },
        loans: if loans.is_null() {
            None
        } else {
            Some(serde_json::from_value(loans).map_err(|e| e.to_string())?)
        },
        ..Default::default()
    };
    from_exports(
        Cash13ExportOptions {
            window_start: start,
            balance_sheet_date: start.yesterday().ok(),
            weeks,
            ..options(Path::new("balance.csv"))
        },
        tax,
        inputs,
        |_| Ok("Code,Account,Amount\n090,Bank,5000\n826,Withholding,-180\n".into()),
    )
}

#[test]
fn absent_supplements_preserve_the_original_receipt_fields_and_wire_format() {
    let export = scheduled(
        "2026-07-01",
        4,
        Value::Null,
        Value::Null,
        &Cash13TaxOptions::default(),
    )
    .unwrap();
    let Cash13TaxReceipt {
        opening_cash,
        window_start,
        weeks,
        receipts,
        disbursements,
        bas,
        paygw,
        assumptions,
    } = export.receipt();
    let original = Cash13TaxReceipt {
        opening_cash,
        window_start,
        weeks,
        receipts,
        disbursements,
        bas,
        paygw,
        assumptions,
    };
    assert_eq!(json!(original), json!(export.full_receipt()));
    let empty = scheduled(
        "2026-07-01",
        4,
        json!([]),
        json!([]),
        &Cash13TaxOptions::default(),
    )
    .unwrap();
    let summary = empty.full_receipt();
    assert_eq!(summary.loans.unwrap().count, 0);
    assert_eq!(summary.payroll.unwrap().events, 0);
}

#[test]
fn earlier_super_lands_inside_the_window_but_prior_withholding_is_only_paid_once() {
    let tax = Cash13TaxOptions {
        paygw_accounts: vec!["826".into()],
        paygw_withholder: Some(PaygWithholder::Medium),
        ..Default::default()
    };
    let payroll = json!([
        {"name":"Prior","net_wages":300,"super_guarantee":50,"payg_withholding":180,"cadence":"monthly","first_payday":"2026-06-30","end_date":"2026-06-30"},
        {"name":"Now","net_wages":500,"super_guarantee":60,"payg_withholding":90,"cadence":"monthly","first_payday":"2026-07-01","end_date":"2026-07-01"},
        {"name":"Later","net_wages":100,"super_guarantee":80,"payg_withholding":100,"cadence":"weekly","first_payday":"2026-08-12"}
    ]);
    let export = scheduled("2026-07-01", 6, payroll, Value::Null, &tax).unwrap();
    let r = export.full_receipt();
    let p = r.payroll.unwrap();
    assert_eq!(
        (
            p.net_wages_total,
            p.super_guarantee_total,
            p.payg_withholding_total,
            p.events
        ),
        (500.0, 110.0, 0.0, 3)
    );
    assert_eq!(r.base.disbursements.total, 790.0);
    let flows = &export.config().disbursements;
    assert_eq!(
        flows
            .iter()
            .map(|f| (f.amount, f.start_week))
            .collect::<Vec<_>>(),
        [(180., 3), (50., 4), (500., 1), (60., 2)]
    );
    assert!(flows[1].name.contains("due 2026-07-28"));
    assert!(flows[3].name.contains("due 2026-07-10"));
}

#[test]
fn opening_and_in_window_withholding_can_share_a_payment_date() {
    let tax = Cash13TaxOptions {
        paygw_accounts: vec!["826".into()],
        paygw_withholder: Some(PaygWithholder::Medium),
        ..Default::default()
    };
    let payroll = json!([{
        "name":"Staff","net_wages":0,"super_guarantee":0,"payg_withholding":90,
        "cadence":"monthly","first_payday":"2026-10-21","end_date":"2026-10-21"
    }]);
    let export = scheduled("2026-10-19", 6, payroll, Value::Null, &tax).unwrap();
    let receipt = export.full_receipt();
    assert_eq!(receipt.payroll.unwrap().payg_withholding_total, 90.0);
    assert_eq!(receipt.base.disbursements.total, 270.0);
    assert_eq!(
        export
            .config()
            .disbursements
            .iter()
            .map(|f| (f.amount, f.start_week))
            .collect::<Vec<_>>(),
        [(180., 6), (90., 6)]
    );
}

#[test]
fn payg_is_grouped_by_due_date_and_never_paid_on_the_exclusive_end() {
    let tax = Cash13TaxOptions {
        paygw_withholder: Some(PaygWithholder::Medium),
        ..Default::default()
    };
    let payroll = json!([
        {"name":"Team A","net_wages":0,"super_guarantee":0,"payg_withholding":0.1,"cadence":"weekly","first_payday":"2026-10-21","end_date":"2026-10-21"},
        {"name":"Team B","net_wages":0,"super_guarantee":0,"payg_withholding":0.2,"cadence":"monthly","first_payday":"2026-10-25","end_date":"2026-10-25"}
    ]);
    // October withholding falls on Monday 23 November. The 5-week window ends that morning.
    let early = scheduled("2026-10-19", 5, payroll.clone(), Value::Null, &tax).unwrap();
    assert!(early.config().disbursements.is_empty());
    let export = scheduled("2026-10-19", 6, payroll, Value::Null, &tax).unwrap();
    let r = export.full_receipt();
    assert_eq!(r.payroll.unwrap().events, 2);
    assert_eq!(r.base.disbursements.count, 1);
    assert_eq!(r.base.disbursements.total, 0.3);
    assert!(
        r.base
            .assumptions
            .iter()
            .any(|s| s.contains("no opening BAS payment"))
    );
}

#[test]
fn initial_super_lag_and_calendar_review_are_disclosed() {
    let run = |start, pay| scheduled(start, 5, pay, Value::Null, &Cash13TaxOptions::default());
    let initial = json!([{"name":"New","net_wages":0,"super_guarantee":300,"cadence":"monthly","first_payday":"2026-07-01","end_date":"2026-07-01","payday_super_kind":"initial_contribution"}]);
    for (start, week) in [("2026-06-29", 5), ("2026-07-20", 2)] {
        let export = run(start, initial.clone()).unwrap();
        let flow = &export.config().disbursements[0];
        assert_eq!(flow.start_week, week);
        assert!(flow.name.contains("due 2026-07-29"));
    }
    let before = run(
        "2026-01-01",
        json!([{
            "name":"Old","net_wages":0,"super_guarantee":200,"cadence":"monthly",
            "first_payday":"2025-12-29","end_date":"2025-12-29"
        }]),
    )
    .unwrap();
    assert!(before.config().disbursements.is_empty());
    assert!(
        before
            .receipt()
            .assumptions
            .iter()
            .any(|s| s.contains("Pre-review super omission"))
    );
    let slow = run(
        "2026-10-01",
        json!([{
            "name":"Slow","net_wages":0,"super_guarantee":250,"cadence":"monthly",
            "first_payday":"2026-10-01","end_date":"2026-10-01","clearing_house_business_days":10
        }]),
    )
    .unwrap();
    let p = slow.full_receipt().payroll.unwrap();
    assert!(p.statutory_breach_risk);
    let risk = &p.breach_risk_events[0];
    assert!(risk.expected_receipt_date > risk.due_date);
    assert_eq!(slow.config().disbursements[0].start_week, 1);
    assert!(
        slow.receipt()
            .assumptions
            .iter()
            .any(|s| s.contains("Statutory breach risk"))
    );
}

#[test]
fn unresolved_super_dates_are_planned_early_and_disclosed() {
    let run = |end: &str| {
        let payroll = json!([{
            "name":"Staff","net_wages":0,"super_guarantee":750,"cadence":"weekly",
            "first_payday":"2026-12-11","end_date":end
        }]);
        scheduled(
            "2026-12-21",
            3,
            payroll,
            Value::Null,
            &Cash13TaxOptions::default(),
        )
        .unwrap()
    };
    let export = run("2026-12-18");
    let flow = &export.config().disbursements[1];
    assert_eq!(
        flow.name,
        "Staff super guarantee (payday 2026-12-18, due 2026-12-31)"
    );
    assert_eq!(flow.start_week, 2);
    let disclosed = |export: &Cash13TaxExport| {
        export.receipt().assumptions.iter().any(|text| {
            text.contains(
                "Staff payday 2026-12-18 (due 2026-12-31, possibly 2027-01-04 or 2027-01-05)",
            )
        })
    };
    assert!(disclosed(&export));
    let summary = serde_json::to_value(export.full_receipt().payroll.unwrap()).unwrap();
    assert_eq!(
        summary["unresolved_due_dates"],
        json!([{"schedule":"Staff","payday":"2026-12-18","amount":750.0,"due_date":"2026-12-31",
            "later_possible_due_dates":["2027-01-04","2027-01-05"],
            "treated_as_paid_before_opening":false}])
    );
    let missing = "Loan repayments and other unscheduled recurring costs are not derived: add them to the config \
                   before relying on the forecast.";
    let missing = format!("When derived from exports as at 2026-12-20: {missing}");
    assert_eq!(export.config().notes, [missing]);
    let settled = run("2026-12-11");
    assert!(!disclosed(&settled));
    assert!(
        settled
            .full_receipt()
            .payroll
            .unwrap()
            .unresolved_due_dates
            .is_empty()
    );
}

#[test]
fn super_left_out_at_opening_is_listed_and_kept_in_the_config() {
    for (payday, lead, opening, dates) in [
        (
            "2026-12-18",
            0,
            "2027-01-04",
            "due 2026-12-31, possibly 2027-01-04 or 2027-01-05",
        ),
        (
            "2026-10-23",
            0,
            "2026-11-04",
            "due 2026-11-03, possibly 2026-11-04",
        ),
        // The clearing-house lead puts cash before opening, though the due date is after it.
        (
            "2026-12-18",
            2,
            "2026-12-30",
            "due 2026-12-31, possibly 2027-01-04 or 2027-01-05",
        ),
    ] {
        let payroll = json!([{
            "name":"Staff","net_wages":0,"super_guarantee":750,"cadence":"weekly",
            "first_payday":payday,"end_date":payday,"clearing_house_business_days":lead
        }]);
        let export = scheduled(
            opening,
            13,
            payroll,
            Value::Null,
            &Cash13TaxOptions::default(),
        )
        .unwrap();
        let note = format!(
            "Super treated as paid before opening: Staff payday {payday}, 750.00 ({dates}). This forecast leaves \
             it out. If it is still unpaid on {opening}, add it as a payment."
        );
        assert!(export.config().disbursements.is_empty());
        assert!(export.receipt().assumptions.contains(&note));
        let receipt = export.full_receipt();
        let item = &receipt.payroll.unwrap().unresolved_due_dates[0];
        assert!(item.treated_as_paid_before_opening);
        assert_eq!(item.amount, 750.0);
        let saved = crate::load_cash13_config(&export.yaml().unwrap()).unwrap();
        let missing = "Loan repayments and other unscheduled recurring costs are not derived: add them to the config \
                       before relying on the forecast.";
        let balance_date = opening.parse::<Date>().unwrap().yesterday().unwrap();
        let missing = format!("When derived from exports as at {balance_date}: {missing}");
        assert_eq!(saved.notes, [note, missing]);
    }
}

#[test]
fn super_uses_the_initiation_date_even_when_the_fund_receives_cash_in_the_window() {
    let payroll = json!([{
        "name":"Early","net_wages":100,"super_guarantee":15,"cadence":"weekly",
        "first_payday":"2026-07-01","end_date":"2026-07-01","clearing_house_business_days":2
    }]);
    // The 10 July deadline requires the 8 July cash movement.
    let run = |start| {
        scheduled(
            start,
            1,
            payroll.clone(),
            Value::Null,
            &Cash13TaxOptions::default(),
        )
        .unwrap()
    };
    let at_open = run("2026-07-08");
    assert_eq!(at_open.receipt().disbursements.total, 15.);
    assert_eq!(at_open.config().disbursements[0].start_week, 1);
    assert!(run("2026-07-09").config().disbursements.is_empty());
}

#[test]
fn reject_bad_schedules_even_when_paydays_are_outside_the_window() {
    let valid = json!({"name":"Staff","net_wages":100,"super_guarantee":10,"cadence":"monthly","first_payday":"2027-02-01"});
    let run = |pay, loans| scheduled("2026-10-01", 5, pay, loans, &Cash13TaxOptions::default());
    for change in [
        json!({"net_wages":true}),
        json!({"net_wages":-1}),
        json!({"super_guarantee":-1}),
        json!({"payg_withholding":-1}),
        json!({"payg_withholding":1}),
        json!({"name":" "}),
        json!({"cadence":"quarterly"}),
        json!({"end_date":"2026-12-01"}),
        json!({"payday_super_kind":"initial_contribution"}),
        json!({"clearing_house_business_days":1.5}),
        json!({"first_payday":"2026-06-30","end_date":"2026-06-30","payday_super_kind":"initial_contribution"}),
        json!({"first_payday":"2026-1-01"}),
        json!({"super":1}),
    ] {
        let mut pay = valid.clone();
        pay.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        assert!(run(json!([pay]), Value::Null).is_err(), "{pay}");
    }
    let mut copy = valid.clone();
    copy["name"] = json!(" Staff ");
    assert!(run(json!([valid, copy]), Value::Null).is_err());
    let loan = json!({"name":"Plant","amount":10,"first_payment_date":"2026-10-31","recurrence":"monthly"});
    for change in [
        json!({"amount":0}),
        json!({"amount":"10"}),
        json!({"recurrence":"once"}),
        json!({"end_date":"2025-01-01"}),
    ] {
        let mut payment = loan.clone();
        payment
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        assert!(run(Value::Null, json!([payment])).is_err(), "{payment}");
    }
    assert!(run(Value::Null, json!([loan, loan])).is_err());
}

#[test]
fn loan_dates_jump_to_the_window_without_losing_the_original_day() {
    let example = |period: &str, first: &str, until: &str| json!({"name":period,"amount":5,"first_payment_date":first,"end_date":until,"recurrence":period});
    let loans = json!([
        example("weekly", "2000-01-01", "2027-02-06"),
        example("biweekly", "2027-01-18", "2027-02-15"),
        example("monthly", "2027-01-31", "2027-03-31"),
        example("quarterly", "2026-11-30", "2027-02-28")
    ]);
    let export = scheduled(
        "2027-02-01",
        10,
        Value::Null,
        loans,
        &Cash13TaxOptions::default(),
    )
    .unwrap();
    assert_eq!(
        export
            .config()
            .disbursements
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        [
            "weekly (2027-02-06)",
            "biweekly (2027-02-01)",
            "biweekly (2027-02-15)",
            "monthly (2027-02-28)",
            "monthly (2027-03-31)",
            "quarterly (2027-02-28)"
        ]
    );
    assert_eq!(export.receipt().disbursements.total, 30.0);
}

fn options(balance_sheet: &Path) -> Cash13ExportOptions<'_> {
    Cash13ExportOptions {
        balance_sheet,
        balance_sheet_date: Date::new(2026, 12, 31).ok(),
        bank_accounts: &["090"],
        window_start: Date::new(2027, 1, 1).unwrap(),
        receivables: None,
        payables: None,
        bas_accounts: &[],
        weeks: 13,
    }
}

#[test]
fn aged_listings_are_compared_with_their_control_accounts() {
    let run = |sheet: &'static str, receivables: &[&str], payables: &[&str], files: bool| {
        let mut ar_reads = 0;
        let mut ap_reads = 0;
        let opts = Cash13ExportOptions {
            receivables: files.then_some(Path::new("ar")),
            payables: files.then_some(Path::new("ap")),
            ..options(Path::new("bank"))
        };
        let extra = Supplements {
            receivables_accounts: receivables.iter().map(|key| key.to_string()).collect(),
            payables_accounts: payables.iter().map(|key| key.to_string()).collect(),
            ..Default::default()
        };
        let result = from_exports(opts, &Cash13TaxOptions::default(), extra, |file| {
            Ok(match file.to_str().unwrap() {
                "bank" => sheet,
                "ar" => {
                    ar_reads += 1;
                    "Customer,Invoice,Due Date,Due\nA,1,2027-01-05,600.20\nB,2,2027-01-06,400.10\n"
                }
                "ap" => {
                    ap_reads += 1;
                    "Supplier,Bill,Due Date,Due\nC,3,2027-01-05,700\n"
                }
                _ => unreachable!(),
            }
            .into())
        });
        assert!(
            ar_reads <= 1 && ap_reads <= 1,
            "ar={ar_reads} ap={ap_reads}"
        );
        result
    };
    let sheet = "Code,Account,Amount\n090,Bank,5000\n610,Debtors,700.10\n611,Retentions,300.20\n800,Creditors,-450\n";
    let export = run(sheet, &["610", "Retentions"], &["800"], true).unwrap();
    let gap = "The aged payables total 700.00, but the balance of 800 as at 2026-12-31 is 450.00. The listing is \
               250.00 higher: find the difference before relying on the forecast.";
    let assumptions = &export.receipt().assumptions;
    assert_eq!(
        assumptions[assumptions.len() - 3..assumptions.len() - 1],
        [
            "The aged receivables total 1000.30, which agrees with the balance of 610, Retentions as at 2026-12-31.",
            gap
        ]
    );
    assert_eq!(export.config().notes[0], gap);
    assert_eq!(export.config().notes.len(), 2);

    let lower = run(
        "Code,Account,Amount\n090,Bank,5000\n610,Debtors,1200\n",
        &["610"],
        &[],
        true,
    )
    .unwrap();
    assert_eq!(lower.config().notes.len(), 2);
    assert_eq!(
        lower.config().notes[0],
        "The aged receivables total 1000.30, but the balance of 610 as at 2026-12-31 is 1200.00. \
         The listing is 199.70 lower: find the difference before relying on the forecast."
    );
    let unnamed = "The aged payables were not compared with the ledger, because no payables control account was named.";
    assert!(lower.receipt().assumptions.contains(&unnamed.into()));

    let failure = |receivables: &[&str], payables: &[&str], files| {
        run(sheet, receivables, payables, files).unwrap_err()
    };
    assert_eq!(
        failure(&["610"], &[], false),
        "receivables_accounts needs an aged receivables export to compare"
    );
    assert_eq!(
        failure(&[], &["800"], false),
        "payables_accounts needs an aged payables export to compare"
    );
    assert_eq!(
        failure(&[""], &[], true),
        "receivables_accounts cannot contain an empty or blank account code or name"
    );
    assert_eq!(
        failure(&[], &["   "], true),
        "payables_accounts cannot contain an empty or blank account code or name"
    );
    assert_eq!(
        failure(&["999"], &[], true),
        "receivables account '999' is not an account code or name in the balance sheet export"
    );
}

#[test]
fn aged_tie_out_compares_half_even_rounded_cents_and_history_mode_reads_once() {
    let compare = |listed: &str, ledger: &str| {
        let mut ar_reads = 0;
        let opts = Cash13ExportOptions {
            receivables: Some(Path::new("ar")),
            ..options(Path::new("bank"))
        };
        let extra = Supplements {
            receivables_accounts: vec!["610".into()],
            ..Default::default()
        };
        let export = from_exports(opts, &Cash13TaxOptions::default(), extra, |file| {
            Ok(match file.to_str().unwrap() {
                "bank" => format!("Code,Account,Amount\n090,Bank,5000\n610,Debtors,{ledger}\n"),
                "ar" => {
                    ar_reads += 1;
                    format!("Customer,Invoice,Due Date,Due\nA,1,2027-01-05,{listed}\n")
                }
                _ => unreachable!(),
            })
        })
        .unwrap();
        assert_eq!(ar_reads, 1);
        export
    };
    let agrees = compare("100.004", "99.996");
    assert_eq!(agrees.config().notes.len(), 1);
    assert!(
        agrees.receipt().assumptions.contains(
            &"The aged receivables total 100.00, which agrees with the balance of 610 as at 2026-12-31.".into()
        )
    );
    let differs = compare("100.015", "100.01");
    assert_eq!(differs.config().notes.len(), 2);
    assert_eq!(
        differs.config().notes[0],
        "The aged receivables total 100.02, but the balance of 610 as at 2026-12-31 is 100.01. \
         The listing is 0.01 higher: find the difference before relying on the forecast."
    );

    let mut open_reads = 0;
    let opts = Cash13ExportOptions {
        receivables: Some(Path::new("aged")),
        ..options(Path::new("bank"))
    };
    let extra = Supplements {
        paid_invoices: Some(Path::new("paid")),
        paid_receipts: Some(Path::new("receipts")),
        receivables_accounts: vec!["610".into()],
        ..Default::default()
    };
    let export = from_exports(opts, &Cash13TaxOptions::default(), extra, |file| {
        Ok(match file.to_str().unwrap() {
            "bank" => "Code,Account,Amount\n090,Bank,5000\n610,Debtors,400\n".into(),
            "aged" => {
                open_reads += 1;
                "Customer,Invoice,Issued on,Due Date,Due\nA,open,2026-11-01,2027-01-05,500\n".into()
            }
            "paid" => format!("{PAID}001,A,2026-07-01,2026-08-01,60\n"),
            "receipts" => format!("{RECEIVED}001,2026-08-10,60\n"),
            _ => unreachable!(),
        })
    })
    .unwrap();
    assert_eq!(open_reads, 1);
    assert_eq!(
        export.config().notes[0],
        "The aged receivables total 500.00, but the balance of 610 as at 2026-12-31 is 400.00. \
         The listing is 100.00 higher: find the difference before relying on the forecast."
    );
}

fn history_export(aged: &str, invoices: &str, receipts: &str) -> Result<Cash13TaxExport, String> {
    let opts = Cash13ExportOptions {
        receivables: Some(Path::new("aged")),
        ..options(Path::new("bank"))
    };
    let extra = Supplements {
        paid_invoices: Some(Path::new("paid")),
        paid_receipts: Some(Path::new("receipts")),
        ..Default::default()
    };
    from_exports(opts, &Cash13TaxOptions::default(), extra, |file| {
        Ok(match file.to_str().unwrap() {
            "bank" => "Code,Account,Amount\n090,Bank,5000\n".into(),
            "aged" => format!("Customer,Invoice,Issued on,Due Date,Due\n{aged}"),
            "paid" => invoices.into(),
            "receipts" => receipts.into(),
            _ => unreachable!(),
        })
    })
}

const PAID: &str = "invoice,customer,issued_on,due_on,amount\n";
const RECEIVED: &str = "invoice,received_on,amount\n";

#[test]
fn history_counts_settled_invoices_not_instalments_and_conditions_on_lateness() {
    let mut invoices = PAID.to_string();
    let mut receipts = RECEIVED.to_string();
    let aged = "A,open,01/11/2026,22/12/2026,500\n";
    for (i, late) in [9, 10, 11, 12, 30, 40, 10, 50].into_iter().enumerate() {
        let customer = if i == 6 { "B" } else { "A" };
        let date = Date::new(2026, 8, 1).unwrap() + (late as i64).days();
        invoices.push_str(&format!("00{i},{customer},2026-07-01,2026-08-01,60\n"));
        if i == 0 {
            for _ in 0..6 {
                receipts.push_str(&format!("00{i},{date},10\n"));
            }
        } else {
            receipts.push_str(&format!("00{i},{date},60\n"));
        }
        let export = history_export(aged, &invoices, &receipts).unwrap();
        let r = export.full_receipt().receivables_prediction.unwrap();
        assert_eq!(r.history.eligible_paid_count, i + 1);
        let label = &export.config().receipts[0].name;
        match i {
            0..=5 => assert!(label.contains("due-date fallback")),
            6 => {
                assert_eq!(r.pooled_predicted_count, 1);
                assert!(label.contains("11 days late"));
            }
            _ => {
                assert_eq!(r.customer_predicted_count, 1);
                assert!(label.contains("12 days late"));
            }
        }
    }
    let after = history_export(
        "A,open,2026-12-01,2027-06-01,45\n",
        &format!("{PAID}001,A,2026-09-01,2026-10-01,10\n"),
        &format!("{RECEIVED}001,2026-10-10,10\n"),
    )
    .unwrap();
    let p = after.full_receipt().receivables_prediction.unwrap();
    assert_eq!(
        (
            p.after_window_count,
            p.fallback_receipt_count,
            p.fallback_receipt_amount
        ),
        (1, 1, 45.0)
    );
    assert!(after.config().receipts.is_empty());
}

#[test]
fn long_prediction_labels_fold_only_single_spaces_and_round_trip() {
    let first = "A".repeat(71);
    let second = "x".repeat(77);
    let line = format!("- name: '{first}  sale {second} collected'\n");
    let mut result = String::new();
    append_label(&mut result, &line);
    assert_eq!(
        result,
        format!("- name: '{first}  sale\n    {second}\n    collected'\n")
    );
    assert_eq!(
        yaml_serde::from_str::<yaml_serde::Value>(&line).unwrap(),
        yaml_serde::from_str::<yaml_serde::Value>(&result).unwrap()
    );
    for value in [
        format!("- name: \"{second} still escaped\"\n"),
        format!("- name: |\n    {second} on two\n    lines\n"),
    ] {
        let mut unchanged = String::new();
        append_label(&mut unchanged, &value);
        assert_eq!(unchanged, value);
    }
}

#[test]
fn malformed_history_is_refused_before_the_cutoff_filter() {
    let aged = "A,open,2026-12-01,2027-01-02,90\n";
    let invoice = format!("{PAID}001,A,2026-07-01,2026-08-01,100\n");
    let receipt = format!("{RECEIVED}001,2027-01-03,100\n");
    for bad in [
        "",
        "invoice,customer,issued_on,amount\n",
        "invoice,customer,issued_on,due_on,amount,amount\n",
        &format!("{PAID}001,A,2026-10-01,2026-09-01,100\n"),
        &format!("{PAID}001,,2026-07-01,2026-08-01,100\n"),
        &format!("{PAID}001,A,2026-07-01\n"),
        &format!("{PAID}001,\"A,2026-07-01,2026-08-01,100\n"),
    ] {
        assert!(history_export(aged, bad, &receipt).is_err(), "{bad}");
    }
    for row in [
        "001,2027-01-04,0",
        "001,2027-01-04,NaN",
        "001,2027-01-04,1",
        "001,2026-06-01,100",
        "001,04/01/2027,100",
        "1,2027-01-04,100",
    ] {
        assert!(
            history_export(aged, &invoice, &format!("{RECEIVED}{row}\n")).is_err(),
            "{row}"
        );
    }
    for row in [
        "A,open,,2027-01-02,90",
        "A,open,2027-01-10,2027-01-10,90",
        "A,open,2026-12-03,2026-11-01,90",
        "A,open,invalid,2027-01-02,90",
    ] {
        assert!(history_export(row, &invoice, &receipt).is_err(), "{row}");
    }
    let huge = "A,1,2026-11-01,2026-12-31,1e308\nB,2,2026-11-01,2026-12-31,1e308\n";
    assert_eq!(
        history_export(huge, &invoice, &receipt).unwrap_err(),
        "fallback receipts total must be finite"
    );
}

#[test]
fn opening_cash_requires_the_day_before_the_window_and_records_its_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("balance.csv");
    let leap_day = Date::new(2024, 2, 29).unwrap();
    let import = |balance_sheet_date| {
        cash13_config_from_exports(Cash13ExportOptions {
            window_start: leap_day.tomorrow().ok().unwrap(),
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
        import(leap_day.yesterday().ok())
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
        assert_eq!(bas.due_date, Date::new(2027, 3, 2).unwrap());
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
            balance_sheet_date: Date::new(2026, 12, 29).ok(),
            window_start: Date::new(2026, 12, 30).unwrap(),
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
                balance_sheet_date: Date::new(2026, 9, 30).ok(),
                window_start: Date::new(2026, 10, 1).unwrap(),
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
