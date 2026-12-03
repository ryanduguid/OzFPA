use au_fpa_pack::{bas_schedule, cash13, gst_weekly_flows, monthly_gst, settlement_weekly_flows};
use serde_json::{Value, json};

const MONTHLY: &str = include_str!("monthly-gst.yaml");
const GST: &str = include_str!("gst-weekly.yaml");
const SETTLEMENT: &str = include_str!("weekly-settlement.yaml");

#[test]
fn monthly_gst_validates_the_months_and_signed_amounts() {
    let rows = monthly_gst(MONTHLY).unwrap();
    assert_eq!(rows["2026-10"].output_gst, 100.0);
    assert_eq!(rows["2026-12"].input_gst, 90.0);
    assert_eq!(rows["2026-12"].net_gst, -50.0);
    let adjustments =
        monthly_gst("gst: {gst_rate: 0.125}\nrevenue: {0001-01: -100}\npurchases: {0001-01: -4}")
            .unwrap();
    assert_eq!(adjustments["0001-01"].net_gst, -12.0);
    for (old, new) in [
        ("2026-11: 1200", "2026-09: 1200"),
        ("2026-11", "2026-09"),
        ("2026-10", "0000-01"),
        ("1250", ".nan"),
        ("1800", ".inf"),
        ("taxable_sales_pct: 0.8", "gst_rate: 1e307"),
    ] {
        assert!(monthly_gst(&MONTHLY.replace(old, new)).is_err(), "{old}");
    }
    assert!(monthly_gst("gst: {}\nrevenue: null\npurchases: {}").is_err());
}

#[test]
fn gst_cash_moves_only_refunds_and_keeps_input_order() {
    let base: Value =
        serde_json::to_value(yaml_serde::from_str::<yaml_serde::Value>(GST).unwrap()).unwrap();
    let refund = base["schedule"][0].clone();
    let mut payment = refund.clone();
    payment["amount"] = json!(19.0);
    let mut small = refund.clone();
    small["amount"] = json!(-0.125);
    let mut zero = payment.clone();
    zero["amount"] = json!(0.0);
    zero["due_date"] = json!("2027-03-21");
    let mut input = base.clone();
    input["schedule"] = json!([small, payment, zero, refund]);
    let flows = gst_weekly_flows(&input.to_string()).unwrap();
    let rows = |flows: &[au_fpa_pack::Flow]| {
        flows
            .iter()
            .map(|f| (f.start_week, f.amount))
            .collect::<Vec<_>>()
    };
    assert_eq!(rows(&flows.receipts), [(3, 0.125), (3, 10.0)]);
    assert_eq!(rows(&flows.disbursements), [(2, 19.0), (4, 0.0)]);

    for day in ["2027-02-21", "2027-03-22"] {
        input["expected_receipt_on"]["2027Q2"] = json!(day);
        let flows = gst_weekly_flows(&input.to_string()).unwrap();
        assert!(flows.receipts.is_empty());
        assert_eq!(rows(&flows.disbursements), [(2, 19.0), (4, 0.0)]);
    }
    input["expected_receipt_on"] = json!({"2027Q2":"2027-2-22"});
    assert!(gst_weekly_flows(&input.to_string()).is_err());
    input["expected_receipt_on"] = json!({"2027Q3":"2027-02-22", "2027Q1":"2027-02-22"});
    assert!(
        gst_weekly_flows(&input.to_string())
            .unwrap_err()
            .ends_with("2027Q1, 2027Q3")
    );
    input["expected_receipt_on"] = json!({"2027Q2":"2027-02-22"});
    input["schedule"] = json!([payment]);
    assert!(
        gst_weekly_flows(&input.to_string())
            .unwrap_err()
            .contains("no refund")
    );

    assert!(gst_weekly_flows(&GST.replace("weeks: 4", "weeks: 0")).is_err());
    assert!(gst_weekly_flows(&GST.replace("amount: -10", "amount: -.inf")).is_err());
}

#[test]
fn payroll_uses_the_cash_date_even_when_the_due_date_is_outside_the_week() {
    let flows = settlement_weekly_flows(SETTLEMENT).unwrap();
    assert_eq!(
        flows
            .iter()
            .map(|f| (f.name.as_str(), f.start_week, f.amount))
            .collect::<Vec<_>>(),
        [
            ("net_wages 2027-02", 1, 20.0),
            ("super_guarantee 2027-02", 1, 5.0)
        ]
    );
    let mut input =
        serde_json::to_value(yaml_serde::from_str::<yaml_serde::Value>(SETTLEMENT).unwrap())
            .unwrap();
    let mut due = input["payroll"][1].clone();
    due["due_date"] = json!("2027-03-22");
    let mut before = due.clone();
    before["obligation_date"] = json!("2027-02-19");
    before["cash_date"] = json!("2027-02-21");
    let mut after = due.clone();
    after["cash_date"] = json!("2027-03-22");
    let mut last = due.clone();
    last["cash_date"] = json!("2027-03-21");
    input["payroll"] = json!([after, last, before, due]);
    let flows = settlement_weekly_flows(&input.to_string()).unwrap();
    assert_eq!(
        flows.iter().map(|f| f.start_week).collect::<Vec<_>>(),
        [4, 1]
    );
    for (old, new) in [
        ("weeks: 4", "weeks: 0"),
        ("weeks: 4", "weeks: true"),
        ("net_wages", "unknown"),
        ("source_period: 2027-02", "source_period: 2027-2"),
        ("amount: 5", "amount: -0.1"),
        ("due_date: 2027-03-01", "due_date: 2027-02-21"),
        ("cash_date: 2027-02-28", "cash_date: 2027-02-21"),
    ] {
        assert!(
            settlement_weekly_flows(&SETTLEMENT.replace(old, new)).is_err(),
            "{old}"
        );
    }
}

#[test]
fn gst_and_payroll_flows_feed_the_weekly_forecast() {
    let net = monthly_gst(MONTHLY)
        .unwrap()
        .into_iter()
        .map(|(month, row)| (month, row.net_gst))
        .collect::<std::collections::BTreeMap<_, _>>();
    let schedule = bas_schedule(&json!({"gst":{},"net_gst":net}).to_string()).unwrap();
    assert_eq!(schedule.len(), 1);
    let flows = gst_weekly_flows(
        &json!({"schedule":schedule,"window_start":"2027-02-22","weeks":4}).to_string(),
    )
    .unwrap();
    let payroll = settlement_weekly_flows(SETTLEMENT).unwrap();
    let cfg = json!({
        "opening_cash":100, "weeks":4, "window_start":"2027-02-22",
        "receipts":flows.receipts, "disbursements":payroll
    });
    let result = cash13(&cfg.to_string(), None).unwrap();
    let cash: Vec<_> = result.weekly.into_iter().map(|w| w.ending_cash).collect();
    assert_eq!(cash, [75.0, 85.0, 85.0, 85.0]);
}
