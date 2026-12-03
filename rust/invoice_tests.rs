use super::run;
use au_fpa_pack::{
    cash13, collection_profile_from_history, predicted_receipts, reforecast_from_actuals,
    risk_week_actions,
};
use serde_json::{Value, json};

const LEDGER: &str = include_str!("receipts.yaml");
const PROFILE: &str = include_str!("profile.yaml");

#[test]
fn instalments_follow_calendar_months_including_empty_months() {
    let output = run(&["collection-profile", "rust/profile.yaml"]);
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!([0.0625, 0.1875, 0.0, 0.75])
    );
    assert_eq!(
        collection_profile_from_history(PROFILE).unwrap(),
        [0.0625, 0.1875, 0.0, 0.75]
    );
    for (old, new) in [
        ("2027-01-01, amount: '75'", "2026-12-30, amount: '75'"),
        ("amount: '75'", "amount: '74.99'"),
        ("'07', received_on", "7, received_on"),
        ("'07'", "' '"),
        ("2026-12-31", "31/12/2026"),
        ("amount: 100", "amount: 0"),
    ] {
        assert!(
            collection_profile_from_history(&PROFILE.replace(old, new)).is_err(),
            "{new}"
        );
    }
}

#[test]
fn weekly_predictions_reject_ambiguous_ids_and_rounded_overpayments() {
    let aliases = LEDGER.replace("P1", "7").replace("P2", "'7'");
    assert!(
        predicted_receipts(&aliases)
            .unwrap_err()
            .contains("duplicate paid invoice 7")
    );

    let mut doc: Value = yaml_serde::from_str(LEDGER).unwrap();
    doc["invoices"][1]["amount"] = json!(1e16);
    doc["receipts"][1]["amount"] = json!(1e16);
    assert!(predicted_receipts(&doc.to_string()).is_ok());
    doc["receipts"].as_array_mut().unwrap().push(json!({
        "invoice":"P2","received_on":"2026-01-11","amount":1
    }));
    assert!(
        predicted_receipts(&doc.to_string())
            .unwrap_err()
            .contains("paid to the cent")
    );
}

#[test]
fn a_large_payment_cannot_hide_an_overpayment() {
    let mut doc = json!({
        "invoices":[{"invoice":1,"issued_on":"2026-01-01","amount":1e16}],
        "receipts":[{"invoice":1,"received_on":"2026-01-01","amount":1e16},
                    {"invoice":1,"received_on":"2026-02-01","amount":1.0}]
    });
    for _ in 0..2 {
        assert!(
            collection_profile_from_history(&doc.to_string())
                .unwrap_err()
                .contains("paid to the cent")
        );
        doc["receipts"].as_array_mut().unwrap().reverse();
    }
    doc["invoices"][0]["amount"] = json!(1e16 + 2.);
    doc["receipts"][1]["amount"] = json!(2.);
    let shares = collection_profile_from_history(&doc.to_string()).unwrap();
    assert_eq!(shares[1], 2. / (1e16 + 2.));
}

#[test]
fn a_payment_just_inside_half_a_cent_counts_but_the_boundary_does_not() {
    let mut doc = json!({
        "invoices":[{"invoice":1,"issued_on":"2026-01-01","amount":0.01}],
        "receipts":[{"invoice":1,"received_on":"2026-01-02","amount":0.005},
                    {"invoice":1,"received_on":"2026-01-02","amount":2e-19}]
    });
    assert_eq!(
        collection_profile_from_history(&doc.to_string()).unwrap(),
        [1.]
    );
    doc["receipts"].as_array_mut().unwrap().pop();
    assert!(collection_profile_from_history(&doc.to_string()).is_err());

    // The same strict boundary applies when the customer paid too much.
    doc["invoices"][0]["amount"] = json!(0.005);
    doc["receipts"][0]["amount"] = json!(0.01);
    assert!(collection_profile_from_history(&doc.to_string()).is_err());
    doc["invoices"][0]["amount"] = json!(0.005_f64.next_up());
    doc["receipts"].as_array_mut().unwrap().push(json!({
        "invoice":1,"received_on":"2026-01-02","amount":7e-19
    }));
    assert_eq!(
        collection_profile_from_history(&doc.to_string()).unwrap(),
        [1.]
    );
}

#[test]
fn monthly_shares_are_independent_of_receipt_order() {
    let mut invoices = Vec::new();
    let mut receipts = Vec::new();
    for (i, amount) in [1e16, 1., 1., 1e16].into_iter().enumerate() {
        let day = if i == 3 { "2026-02-01" } else { "2026-01-01" };
        invoices.push(json!({"invoice":i,"issued_on":"2026-01-01","amount":amount}));
        receipts.push(json!({"invoice":i,"received_on":day,"amount":amount}));
    }
    for _ in 0..3 {
        receipts[..3].rotate_left(1);
        let doc = json!({"invoices":invoices,"receipts":receipts});
        assert_eq!(
            collection_profile_from_history(&doc.to_string()).unwrap(),
            [(1e16 + 2.) / 2e16, 0.5]
        );
    }
}

#[test]
fn refuse_overflow_in_the_collection_total() {
    let doc = json!({
        "invoices":[{"invoice":1,"issued_on":"2026-01-01","amount":1e308},
                    {"invoice":2,"issued_on":"2026-01-01","amount":1e308}],
        "receipts":[{"invoice":1,"received_on":"2026-01-01","amount":1e308},
                    {"invoice":2,"received_on":"2026-02-01","amount":1e308}]
    });
    assert!(collection_profile_from_history(&doc.to_string()).is_err());
}

#[test]
fn half_cent_tolerance_does_not_make_a_zero_flow_match() {
    let input = super::ACTIONS
        .replace("opening_cash: 50", "opening_cash: 0")
        .replace("Supply, amount: 100", "Supply, amount: 0.999")
        .replace("West, amount: 100", "West, amount: 1.004");
    assert_eq!(risk_week_actions(&input).unwrap()[1].amount, 1.004);
    assert!(risk_week_actions(&input.replace("1.004,", "1.0041,")).is_err());
    let zero = input.replace("0.999,", "0,").replace("1.004,", "0.001,");
    assert!(
        risk_week_actions(&zero)
            .unwrap_err()
            .contains("no remaining")
    );
}

#[test]
fn final_instalment_counts_once_and_unplaced_invoices_stay_visible() {
    let p = predicted_receipts(LEDGER).unwrap();
    assert_eq!(p.receivables.len(), 3);
    assert_eq!(p.receipts.len(), 2);
    let a = &p.receivables[0];
    assert_eq!(
        (
            a.basis.as_str(),
            a.age_days,
            a.sample_size,
            a.days_to_pay,
            a.week
        ),
        ("customer", 7, 6, Some(14), Some(2))
    );
    assert_eq!(a.invoice.extra["due_on"].as_str(), Some("2026-03-01"));
    let b = &p.receivables[1];
    assert_eq!((b.basis.as_str(), b.week), ("all customers", Some(3)));
    let c = &p.receivables[2];
    assert_eq!(
        (c.basis.as_str(), c.sample_size, c.week, c.expected_on),
        ("none", 5, None, None)
    );
    let short = predicted_receipts(&LEDGER.replace("weeks: 3", "weeks: 1")).unwrap();
    assert!(short.receipts.is_empty());
    assert_eq!(
        short.receivables[0].expected_on.unwrap().to_string(),
        "2026-03-09"
    );
}

#[test]
fn predicted_rows_supply_actions_when_they_include_due_dates() {
    let p = predicted_receipts(LEDGER).unwrap();
    let mut actions = json!({
        "forecast":{"opening_cash":-1,"window_start":"2026-03-02","weeks":3,"receipts":p.receipts},
        "receivables":p.receivables,"payables":[]
    });
    assert_eq!(
        risk_week_actions(&actions.to_string()).unwrap()[0].source,
        "receivables invoice A"
    );
    actions["receivables"][0]
        .as_object_mut()
        .unwrap()
        .remove("due_on");
    assert!(
        risk_week_actions(&actions.to_string())
            .unwrap_err()
            .contains("due_on")
    );
    let output = run(&["predicted-receipts", "rust/receipts.yaml"]);
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!(p)
    );
}

#[test]
fn keep_identifiers_amounts_and_other_columns() {
    let input = LEDGER
        .replace("invoice: A,", "invoice: 17,")
        .replace("invoice: B,", "invoice: 18446744073709551615,")
        .replace(
            "amount: 200,",
            "amount: '200.25', labels: [East, {paid: false}],",
        );
    let p = predicted_receipts(&input).unwrap();
    assert_eq!(p.receipts[0].amount, 200.25);
    assert!(p.receipts[0].name.starts_with("17 East:"));
    assert!(
        p.receipts[1]
            .name
            .starts_with(&format!("{} West:", u64::MAX))
    );
    assert_eq!(json!(p)["receivables"][0]["labels"][1]["paid"], false);
    let empty = LEDGER.split_once("open_invoices:").unwrap().0.to_string() + "open_invoices: []";
    assert!(predicted_receipts(&empty).unwrap().receivables.is_empty());
}

#[test]
fn refuse_incomplete_histories_and_ambiguous_open_rows() {
    let missing = LEDGER.replace(
        "  - {invoice: P2, received_on: 2026-01-11, amount: 10}\n",
        "",
    );
    assert!(
        predicted_receipts(&missing)
            .unwrap_err()
            .contains("no payment for invoice P2")
    );
    for (old, new) in [
        ("weeks: 3", "weeks: 0"),
        ("invoices:\n", "invoices: []\nother:\n"),
        ("invoice: P2, customer", "invoice: P1, customer"),
        ("invoice: P2, received", "invoice: other, received"),
        ("invoice: P2, received", "invoice: P1, received"),
        ("2026-01-08", "2025-12-31"),
        ("01-02, amount: 4", "01-02, amount: 3.99"),
        ("invoice: C,", "invoice: A,"),
        ("invoice: A,", "invoice: P5,"),
        ("invoice: A,", "invoice: ' ',"),
        ("customer: West", "customer: ' east '"),
        ("02-23, amount", "03-03, amount"),
        ("amount: 200", "amount: false"),
        ("amount: 200", "amount: 0"),
        ("amount: 200", "amount: .nan"),
        ("amount: 200", "amount: 200, extra: [.inf]"),
        ("amount: 200", "amount: 200, week: 2"),
        ("amount: 200", "amount: 200, expected_on: null"),
    ] {
        assert!(
            predicted_receipts(&LEDGER.replace(old, new)).is_err(),
            "{new}"
        );
    }
    let no_receipts =
        LEDGER.split_once("receipts:").unwrap().0.to_string() + "receipts: []\nopen_invoices: []";
    assert!(
        predicted_receipts(&no_receipts)
            .unwrap_err()
            .contains("paid invoices")
    );
    let last = LEDGER
        .replace("2026-03-02", "9999-12-31")
        .replace("2026-02-23", "9999-12-31");
    assert!(predicted_receipts(&last).unwrap_err().contains("calendar"));
}

fn closing() -> Value {
    let mut input: Value = yaml_serde::from_str(LEDGER).unwrap();
    let p = predicted_receipts(LEDGER).unwrap();
    let start = input
        .as_object_mut()
        .unwrap()
        .remove("window_start")
        .unwrap();
    input.as_object_mut().unwrap().remove("weeks");
    input["forecast"] = json!({
    "opening_cash":10,"weeks":3,"window_start":start,"receipts":p.receipts,
    "disbursements":[
        {"name":" Once ","amount":2,"start_week":1},
        {"name":"Fortnight","amount":5,"start_week":1,"recurrence":"biweekly"},
        {"name":"Later","amount":3,"start_week":2,"end_week":3,"recurrence":"weekly"},
        {"name":"Rent","amount":4,"start_week":1,"recurrence":"monthly","anchor_date":"2026-03-31"},
        {"name":"Expired","amount":2,"start_week":1,"end_week":1,"recurrence":"weekly"}
    ]});
    input["actuals_by_week"] =
        json!({"2026-03-02":{"receipts":200,"disbursements":9,"ending_cash":201}});
    input["predicted"] = json!(p.receivables);
    let a = input["open_invoices"].as_array_mut().unwrap().remove(0);
    input["invoices"].as_array_mut().unwrap().push(a);
    input["receipts"]
        .as_array_mut()
        .unwrap()
        .push(json!({"invoice":"A","amount":200,"received_on":"2026-03-04"}));
    input["open_invoices"][0]["amount"] = json!(70);
    input["open_invoices"]
        .as_array_mut()
        .unwrap()
        .push(json!({"invoice":"D","customer":"East","issued_on":"2026-03-09","amount":3}));
    input
}

#[test]
fn packaged_roll_keeps_an_invoice_without_enough_history() {
    let result = run(&["reforecast", "rust/roll.yaml"]);
    assert!(result.status.success(), "{result:?}");
    let doc: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(doc["config"]["opening_cash"], 150.);
    assert_eq!(doc["config"]["disbursements"][0]["start_week"], 2);
    assert_eq!(doc["config"]["receipts"], json!([]));
    assert_eq!(doc["changes"][0]["change"], "new");
    assert_eq!(doc["receivables"][0]["basis"], "none");
}

#[test]
fn roll_from_actual_cash_preserving_recurrences_and_the_order_of_invoices() {
    let mut input = closing();
    let duplicate = input["forecast"]["receipts"][0].clone();
    input["forecast"]["receipts"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    let out = reforecast_from_actuals(&input.to_string()).unwrap();
    assert_eq!(out.config.opening_cash, 201.);
    assert_eq!(out.config.window_start.unwrap().to_string(), "2026-03-09");
    assert_eq!(
        out.changes.iter().map(|r| r.change).collect::<Vec<_>>(),
        ["paid", "changed", "unchanged", "new"]
    );
    assert_eq!(out.changes[1].amount_after, Some(70.));
    assert_eq!(out.config.receipts[0].amount, 200.);
    let forecast = cash13(&json!(out.config).to_string(), None).unwrap();
    assert_eq!(
        forecast
            .weekly
            .iter()
            .map(|w| w.disbursements)
            .collect::<Vec<_>>(),
        [3., 8., 0.]
    );
    input["actuals_by_week"]["2026-03-09"] =
        json!({"receipts":0,"disbursements":1,"ending_cash":200});
    let next = reforecast_from_actuals(&input.to_string()).unwrap();
    assert_eq!(next.config.disbursements[0].start_week, 1);
    assert_eq!(next.config.disbursements[1].end_week, Some(1));
    assert_eq!(
        next.config.disbursements[2]
            .anchor_date
            .unwrap()
            .to_string(),
        "2026-03-31"
    );
}

#[test]
fn invoice_identity_across_snapshots_uses_the_printed_label() {
    let mut input = closing();
    input["predicted"][2]["invoice"] = json!(17);
    input["open_invoices"][1]["invoice"] = json!("17");
    let out = reforecast_from_actuals(&input.to_string()).unwrap();
    assert_eq!(out.changes[2].change, "unchanged");
    input["open_invoices"][2]["invoice"] = json!(17);
    assert!(reforecast_from_actuals(&input.to_string()).is_err());
}

#[test]
fn reject_partial_or_inconsistent_rolls() {
    for field in ["net_cash", "headroom"] {
        let mut input = closing();
        input["actuals_by_week"]["2026-03-02"][field] = json!(99);
        assert!(reforecast_from_actuals(&input.to_string()).is_err());
    }
    for (path, v) in [
        ("/forecast/window_start", Value::Null),
        ("/actuals_by_week", json!({})),
        (
            "/actuals_by_week",
            json!({"2026-03-09":{"receipts":1,"disbursements":0,"ending_cash":11}}),
        ),
        ("/actuals_by_week/2026-03-02/ending_cash", json!(201.01)),
        ("/actuals_by_week/2026-03-02/receipts", json!(true)),
        ("/forecast/receipts/0/end_week", json!(2)),
        ("/forecast/receipts/0/anchor_date", json!("2026-03-02")),
        ("/forecast/receipts/0/amount", json!(199)),
        ("/predicted/0/week", json!(3)),
        ("/predicted/0/days_to_pay", json!(1)),
        ("/predicted/2/sample_size", json!(6)),
        ("/predicted/2/age_days", json!(3)),
        ("/open_invoices", json!([])),
    ] {
        let mut input = closing();
        *input.pointer_mut(path).unwrap() = v;
        assert!(
            reforecast_from_actuals(&input.to_string()).is_err(),
            "{path}"
        );
    }
}

#[test]
fn reject_duplicate_previous_invoices() {
    let mut duplicate = closing();
    let prior = duplicate["predicted"][0].clone();
    duplicate["predicted"].as_array_mut().unwrap().push(prior);
    assert!(
        reforecast_from_actuals(&duplicate.to_string())
            .unwrap_err()
            .contains("duplicate")
    );
}

#[test]
fn reject_a_roll_beyond_the_calendar() {
    let mut last = closing();
    last["forecast"]["window_start"] = json!("9999-12-31");
    last["actuals_by_week"] =
        json!({"9999-12-31":{"receipts":0,"disbursements":0,"ending_cash":10}});
    assert!(
        reforecast_from_actuals(&last.to_string())
            .unwrap_err()
            .contains("calendar")
    );
}

#[test]
fn reforecast_rejects_a_receipts_file_without_partial_output() {
    let bad = run(&["reforecast", "rust/receipts.yaml"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
}
