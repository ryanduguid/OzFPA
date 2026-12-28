//! Reproduce the original fixture sequence so changes stay comparable.

#[path = "models.rs"]
mod models;
mod payroll;
#[path = "../../rust/random.rs"]
mod random;
mod tax;

use jiff::{ToSpan, civil::Date};
use rand_mt::Mt;
use serde_json::{Value, json};

// Python's choice and shuffle draw the bit length of the bound and retry on overflow.
fn index(rng: &mut Mt, bound: usize) -> usize {
    let bits = bound.ilog2() + 1;
    loop {
        let value = (rng.next_u32() >> (32 - bits)) as usize;
        if value < bound {
            return value;
        }
    }
}

fn pick<T: Copy>(rng: &mut Mt, values: &[T]) -> T {
    values[index(rng, values.len())]
}

fn flows(rng: &mut Mt, weeks: usize) -> Vec<Value> {
    let mut rows = Vec::new();
    for (i, rule) in ["once", "weekly", "biweekly", "monthly", "quarterly"]
        .into_iter()
        .enumerate()
    {
        let fraction = random::draw(rng);
        let amounts = [
            json!(0),
            json!(0.1),
            json!(0.2),
            json!(0.3),
            json!(fraction * 500.),
        ];
        let amount = &amounts[index(rng, amounts.len())];
        let mut flow = json!({
            "name": format!("flow {}", i % 3), "start_week": 1 + index(rng, 3),
            "amount": amount, "recurrence": rule
        });
        if i % 2 == 1 {
            flow["end_week"] = json!(3.max(weeks - 1));
        }
        if matches!(rule, "monthly" | "quarterly") {
            flow["anchor_date"] = json!(pick(rng, &["0001-01-31", "2024-02-29", "2025-05-10"]));
        }
        rows.push(flow);
    }
    rows
}

fn weekly(rows: &mut Vec<Value>) {
    let mut rng = random::generator(731);
    for weeks in 1..=52 {
        let opening = [json!(-90.1), json!(0), json!(1.0e15), json!(0.3)];
        let mut config = json!({
            "opening_cash": opening[index(&mut rng, opening.len())],
            "weeks": weeks,
            "window_start": "2024-02-27"
        });
        if weeks % 2 == 1 {
            config["facility_limit"] = json!(100.0);
            config["headroom_buffer"] = json!(0.1);
        }
        let mut changes = json!({"name": "Later"});
        for side in ["receipts", "disbursements"] {
            config[side] = json!(flows(&mut rng, weeks));
            changes[side] =
                json!([{"name": "flow 0", "amount_factor": 1.1, "delay_weeks": weeks % 5}]);
        }
        rows.push(json!(["cash13", config, {"scenarios": [changes]}]));
    }
}

fn current(rows: &mut Vec<Value>) {
    rows.push(json!(["cash13",
        "opening_cash: 0\nweeks: 1\nreceipts: [{name: \"\\u001cA\", start_week: 1, amount: 100}]\ndisbursements: [{name: Rent, start_week: 1, amount: 100}]",
        "scenarios: [{name: Stress, receipts: [{name: A, amount_factor: 0}]}]"]));

    // At this magnitude regrouping the two units changes the result.
    // The second scenario makes both individual additions visible.
    rows.push(json!([
        "cash13",
        include_str!("order.yaml"),
        include_str!("changes.yaml")
    ]));
    for weeks in 1..=52 {
        let config = json!({
            "opening_cash": 150, "weeks": weeks, "facility_limit": 200, "headroom_buffer": 50,
            "disbursements": [{"name": "Rent", "amount": 300, "start_week": 1, "recurrence": "weekly"}]
        });
        let week = weeks.to_string();
        let scenarios = json!([
            {"name": "Equal buffer", "extra_receipts": {(week.clone()): 300}},
            {"name": "Early payment", "opening_cash": 0, "extra_payments": {(week): 30.1}},
            {"name": "No rent", "disbursements": [{"name": "Rent", "amount_factor": 0}]}
        ]);
        rows.push(json!(["cash13", config, {"scenarios": scenarios}]));
    }
}

fn delays(rows: &mut Vec<Value>) {
    let mut rng = random::generator(501);
    let start = Date::new(2026, 1, 29).unwrap();
    let amounts = [0., 0.001, 0.005, 1.005, 2.015, 12.375, 1000., 1e-9];
    // Detect double rounding if integer cents become a float before division.
    rows.push(json!(["cash-floor-bands", {
        "opening_cash": 100000000000000.0, "window_start": start.to_string(),
        "events": [{"id": "cent", "receipts": 0.01, "payments": 0}],
        "delays": [], "seed": 0, "runs": 1
    }, null]));
    for days in 1..=42 {
        let mut events = Vec::new();
        for i in 0..days % 15 {
            let date = start + (index(&mut rng, days + 2) as i64).days();
            let receipts = pick(&mut rng, &amounts);
            events.push(json!({
                "id": format!("event-{i}"), "date": date.to_string(),
                "receipts": receipts, "payments": pick(&mut rng, &amounts)
            }));
        }
        // Reverse the rule and ID order to distinguish them from event order.
        let mut rules = Vec::new();
        for (i, high) in [366, 0, 12].into_iter().enumerate().rev() {
            let ids: Vec<_> = events
                .iter()
                .skip(i)
                .step_by(4)
                .rev()
                .map(|e| &e["id"])
                .collect();
            if !ids.is_empty() {
                rules.push(json!({"ids": ids, "low_days": high / 3, "high_days": high, "basis": "Example"}));
            }
        }
        let opening = -pick(&mut rng, &amounts);
        let seed = [0, 7, 1_u64 << 32, i64::MAX as u64][days % 4];
        let runs = [1, 9, 20, 103][days % 4];
        rows.push(json!(["cash-floor-bands", {
            "opening_cash": opening, "window_start": start.to_string(),
            "window_end": (start + (days as i64 - 1).days()).to_string(),
            "events": events, "delays": rules, "seed": seed,
            "runs": runs, "buffer": pick(&mut rng, &amounts)
        }, null]));
    }
}

fn collections(rows: &mut Vec<Value>) {
    let mut rng = random::generator(97);
    let start = Date::new(2026, 3, 1).unwrap();
    for count in 0..24 {
        let mut events = vec![json!({"id": "rent", "receipts": 0, "payments": 30})];
        let mut invoices = Vec::new();
        for i in 0..count {
            let id = format!("sale-{i}");
            let date = start + (index(&mut rng, 18) as i64).days();
            events.push(json!({
                "id": id, "date": date.to_string(),
                "receipts": pick(&mut rng, &[0.001, 1.005, 12.375, 45.25, 1000.0]), "payments": 0
            }));
            let debtor = pick(&mut rng, &["West", "East", " east ", "É"]);
            let due = start - 6.days() + (index(&mut rng, 24) as i64).days();
            invoices.push(json!({"id": id, "debtor": debtor, "due_date": due.to_string()}));
        }
        for i in (1..invoices.len()).rev() {
            invoices.swap(i, index(&mut rng, i + 1));
        }
        rows.push(json!(["collections", {
            "opening_cash": -1.005, "window_start": start.to_string(), "window_end": "2026-03-10",
            "events": events, "receivables": invoices, "days_sooner": [7, 1, 366]
        }, null]));
    }
}

fn actions(rows: &mut Vec<Value>) {
    let mut rng = random::generator(57);
    let start = Date::new(2026, 3, 2).unwrap();
    for count in 0..32 {
        let mut cfg = json!({
            "window_start": start.to_string(), "weeks": 8, "opening_cash": -125.25,
            "receipts": [], "disbursements": []
        });
        if count % 2 == 0 {
            cfg["facility_limit"] = json!(90);
            cfg["headroom_buffer"] = json!(50);
        }
        let mut invoices = Vec::new();
        let mut bills = Vec::new();
        for i in 0..count {
            let id = format!("item-{i}");
            let amount = pick(&mut rng, &[0.001, 1.125, 2.675, 32.75, 100.0]);
            let week = index(&mut rng, 8) + 1;
            let invoice = index(&mut rng, 2) == 0;
            let due = start - 21.days() + (index(&mut rng, 92) as i64).days();
            let placed = !invoice || index(&mut rng, 5) != 0;
            let mut row =
                json!({"amount":amount, "due_on":due.to_string(), "week":placed.then_some(week)});
            if placed {
                let side = if invoice { "receipts" } else { "disbursements" };
                cfg[side]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"name":id, "amount":amount, "start_week":week}));
            }
            if invoice {
                row["invoice"] = json!(id);
                row["customer"] = json!("East");
                invoices.push(row);
            } else {
                row["bill"] = json!(id);
                row["payee"] = json!("West");
                bills.push(row);
            }
        }
        rows.push(json!(["risk-week-actions", {
            "forecast":cfg, "receivables":invoices, "payables":bills
        }, null]));
    }
}

fn history(rng: &mut Mt, n: usize, start: Date) -> Value {
    let mut invoices = Vec::new();
    let mut receipts = Vec::new();
    let mut open = Vec::new();
    for i in 0..n {
        let customer = pick(rng, &["East", "East", "West"]);
        let id = format!("paid-{i}");
        let issue = start - (120).days();
        let paid = issue + (index(rng, 90) as i64).days();
        invoices.push(
            json!({"invoice":id,"customer":customer,"issued_on":issue.to_string(),"amount":20}),
        );
        for (day, amount) in [(paid, 12), (issue, 8)] {
            receipts.push(json!({"invoice":id,"received_on":day.to_string(),"amount":amount}));
        }
    }
    for i in 0..12 {
        let customer = pick(rng, &["East", "New", "West"]);
        let issue = start - (index(rng, 85) as i64).days();
        open.push(json!({"invoice":format!("open-{i}"),"customer":customer,
            "issued_on":issue.to_string(),"amount": i as f64 + 10.25}));
    }
    json!({"window_start":start.to_string(),"weeks":8,
        "invoices":invoices,"receipts":receipts,"open_invoices":open})
}

fn closed_weeks(case: &Value, start: Date, count: usize) -> Value {
    let mut closed = case.clone();
    let map = closed.as_object_mut().unwrap();
    map.remove("window_start");
    map.remove("weeks");
    closed["forecast"] = json!({
        "opening_cash":50, "window_start":start.to_string(), "weeks":8,
        "facility_limit":250, "headroom_buffer":50,
        "receipts":[{"name":"Sale", "amount":30, "start_week":4}],
        "disbursements":[
            {"name":"Wages","amount":20,"start_week":1,"recurrence":"biweekly","end_week":7},
            {"name":"Rent","amount":11,"start_week":1,"recurrence":"monthly","anchor_date":"2024-01-31"},
            {"name":"Fee","amount":2,"start_week":2,"recurrence":"quarterly","anchor_date":"2024-02-29"}
        ]
    });
    for i in 0..count {
        let day = start + (7 * i as i64).days();
        closed["actuals_by_week"][day.to_string()] = json!({
            "receipts":10.25,"disbursements":12.25,"ending_cash":48.0-2.0*i as f64
        });
    }
    let paid = closed["open_invoices"].as_array_mut().unwrap().remove(0);
    closed["invoices"].as_array_mut().unwrap().push(paid);
    closed["receipts"].as_array_mut().unwrap().push(json!({
        "invoice":"open-0","received_on":start.to_string(),"amount":10.25
    }));
    closed["open_invoices"][0]["amount"] = json!(3.25);
    closed["open_invoices"].as_array_mut().unwrap().push(json!({
        "invoice":"new","customer":"East","issued_on":start.to_string(),"amount":20
    }));
    closed
}

fn receipts(rows: &mut Vec<Value>) {
    let mut rng = random::generator(93);
    let start = Date::new(2024, 2, 26).unwrap();
    for n in 1..=24 {
        let case = history(&mut rng, n * 2, start);
        let mut closed = closed_weeks(&case, start, 1 + n % 8);
        rows.push(json!(["predicted-receipts", case, null]));
        rows.push(json!(["reforecast", case, closed]));
        if n == 1 {
            closed["actuals_by_week"] = json!({
                "2024-02-26":{"receipts":0,"disbursements":0,"ending_cash":50},
                "2024-03-04":{"receipts":9007199254740991_i64,"disbursements":9007199254740991_i64,"ending_cash":50}
            });
            rows.push(json!(["reforecast", case, closed]));
        }
        if n == 24 {
            closed["forecast"]["receipts"][0]["name"] = json!(" Sale ");
            rows.push(json!(["reforecast", case, closed]));
        }
    }
}

fn weekly_score_boundaries(rows: &mut Vec<Value>) {
    // Exercise both C long widths used by the Python reference.
    for (large, small) in [(1_u64 << 53, 1.0), (1_u64 << 63, 1024.0)] {
        rows.push(json!(["weekly-actuals-score", {
            "forecast":{"window_start":"2026-01-01","opening_cash":2},
            "actuals_by_week":{"2026-01-01":{"receipts":3,"disbursements":2,"ending_cash":3,"net_cash":1}},
            "score_lines":["disbursements","ending_cash","net_cash","receipts"],
            "weights":{"disbursements":large,"ending_cash":small,"net_cash":small,"receipts":small}
        },null]));
    }
    rows.push(json!(["weekly-actuals-score", {
        "forecast":{"window_start":"2026-01-01","weeks":2,"opening_cash":2},
        "score_lines":["ending_cash"],
        "actuals_by_week":{
            "2026-01-01":{"receipts":0,"disbursements":0,"ending_cash":2},
            "2026-01-08":{"receipts":9007199254740991_i64,"disbursements":9007199254740991_i64,"ending_cash":2}
        }
    },null]));
    for weights in [
        json!({"receipts":9007199254740991_i64,"disbursements":2}),
        json!({"disbursements":9007199254740991_i64,"ending_cash":2,"receipts":0.5}),
    ] {
        rows.push(json!(["weekly-actuals-score", {
            "forecast":{"window_start":"2026-01-01","opening_cash":2},
            "actuals_by_week":{"2026-01-01":{"receipts":3,"disbursements":2,"ending_cash":3}},
            "weights":weights
        },null]));
    }
    rows.push(json!(["weekly-actuals-score", {
        "forecast":{"opening_cash":-20,"facility_limit":10,"window_start":"2026-01-01","weeks":2,
            "receipts":[{"name":"Sale","amount":5,"start_week":2}]},
        "actuals_by_week":{
            "2026-01-01":{"receipts":6,"disbursements":2,"ending_cash":-16,"net_cash":4,"headroom":-6},
            "2026-01-08":{"receipts":2,"disbursements":5,"ending_cash":-19,"net_cash":-3,"headroom":-9}
        },
        "score_lines":["net_cash","headroom","ending_cash"],
        "weights":{"net_cash":2,"headroom":3,"ending_cash":0}
    },null]));
}

fn weekly_scores(rows: &mut Vec<Value>) {
    let mut rng = random::generator(108);
    let start = Date::new(2025, 7, 1).unwrap();
    for count in 1..=52 {
        let mut receipts = Vec::new();
        let mut costs = Vec::new();
        let mut actuals = json!({});
        let mut balance = -100000.25;
        for i in 0..count {
            let day = start + (7 * i as i64).days();
            let sale = (index(&mut rng, 10000) + 1) as f64 / 100.;
            let paid = (index(&mut rng, 2000) + 1) as f64 / 100.;
            receipts.push(json!({"name":"Sale", "amount":sale*1.03,"start_week":i+1}));
            costs.push(json!({"name":"Cost", "amount":paid*0.97,"start_week":i+1}));
            balance = balance + sale - paid;
            actuals[day.to_string()] =
                json!({"receipts":sale, "disbursements":paid, "ending_cash":balance});
        }
        let mut input = json!({
            "forecast":{"opening_cash":-100000.25,"window_start":start.to_string(),"weeks":52,
                "receipts":receipts,"disbursements":costs},
            "actuals_by_week":actuals
        });
        if count % 2 == 0 {
            input["weights"] = json!({"receipts":0.7,"disbursements":0.1,"ending_cash":0.3});
        }
        rows.push(json!(["weekly-actuals-score", input, null]));
    }
}

fn direct_scores(rows: &mut Vec<Value>) {
    for case in [
        json!({
            "predicted": {"ending_cash": 90, "ebitda": 20, "revenue": 300, "gross_margin": 0.4},
            "actual": {"ending_cash": 100, "ebitda": -10, "revenue": 240, "gross_margin": 1.0/3.0}
        }),
        json!({"predicted": {"loss": -5, "skip": null}, "actual": {"loss": -8},
            "weights": {"loss": 2, "skip": 0}}),
        json!({"predicted": {"x": 1, "y": -2}, "actual": {"x": -2, "y": 5},
            "weights": {"x": 9007199254740993_u64, "y": 17}}),
    ] {
        rows.push(json!(["score-forecast", case, null]));
    }
}

fn monthly(rows: &mut Vec<Value>) {
    let large = 5_000_000_000_000_000_000_i64;
    rows.push(json!(["monthly-actuals-score", {
        "score_lines": ["units", "adjustment"],
        "forecast_by_month": {
            "2026-11": {"units": large, "adjustment": 9223372036854775809_u64},
            "2026-12": {"units": large, "adjustment": i64::MIN}
        },
        "actuals_by_month": {
            "2026-11": {"units": large, "adjustment": 1},
            "2026-12": {"units": large, "adjustment": 0}
        }
    }, null]));
    rows.push(json!([
        "monthly-actuals-score",
        include_str!("../../rust/monthly.yaml"),
        null
    ]));
    for count in [1, 2, 7, 8, 9, 12, 31, 52, 127, 128, 129, 257] {
        let mut forecast = json!({});
        let mut actual = json!({});
        for i in 0..count {
            let key = format!("{}-{:02}", 2000 + i / 12, i % 12 + 1);
            let x = f64::from(i + 1);
            let drift = [1e16, 0.1, -1e16, 0.7, -0.9][i as usize % 5];
            forecast[&key] = json!({
                "revenue": 101.0 + x / 3.0, "gross_profit": 19.0 + x / 9.0,
                "ebitda": drift, "units": 9007199254740993_i64 - i64::from(i)
            });
            actual[&key] = json!({
                "revenue": 95 + i, "gross_profit": 21.0 + x / 11.0,
                "ebitda": -x / 7.0, "units": 9007199254740991_i64 + i64::from(i)
            });
            if i + 1 == count {
                forecast[&key]["ending_cash"] = json!(-42);
                actual[&key]["ending_cash"] = json!(17);
            }
        }
        let mut config = json!({"forecast_by_month":forecast,"actuals_by_month":actual});
        rows.push(json!(["monthly-actuals-score", config, null]));
        config["score_lines"] = json!(["gross_margin", "gross_profit", "units", "absent"]);
        config["weights"] = json!({"gross_margin":3,"gross_profit":2,"units":1,"absent":0});
        rows.push(json!(["monthly-actuals-score", config, null]));
    }
}

fn revenue_bridges(rows: &mut Vec<Value>) {
    rows.push(json!([
        "price-volume-mix",
        include_str!("../../rust/price-volume-mix.yaml"),
        null
    ]));
    for fields in [
        ["2", "3", "0.5025", "0.5025"],
        ["0.0001", "1.75000", "3.40", "3.96"],
        ["123.40", "0", "20.50", "1"],
        ["١٢.٣", "１.２", "12345678912345678912345678901.01", "4.50"],
    ] {
        rows.push(json!(["price-volume-mix", {"lines": [{
            "line": "Assembly",
            "prior_units": fields[0], "current_units": fields[1],
            "prior_price": fields[2], "current_price": fields[3]
        }]}, null]));
    }
}

pub fn inputs() -> Vec<Value> {
    let mut rows = vec![
        json!(["cash13", "opening_cash: 100\nweeks: 1", null]),
        json!([
            "cash13",
            include_str!("../../examples/ridgeline/cash13.yaml"),
            include_str!("../../examples/ridgeline/scenarios.yaml")
        ]),
        json!(["cash13", "opening_cash: 0", null]),
        // Cent-exact flows close at about -1.1e-13, which both compare as $0.00.
        json!([
            "cash13",
            "opening_cash: 1000.30\nweeks: 2\nfacility_limit: 100\nheadroom_buffer: 100\ndisbursements: [{name: Fake bill, start_week: 1, amount: 1000.10}, {name: Fake fee, start_week: 1, amount: 0.20}]",
            "scenarios: [{name: One cent short, extra_payments: {1: 0.01}}]"
        ]),
        json!([
            "cash13",
            "opening_cash: 100\nweeks: 3\nfacility_limit: 500\nopening_drawn: 150\nheadroom_buffer: 455\nreceipts: [{name: Sales, amount: 10, start_week: 2}]\ndisbursements: [{name: Bill, amount: 50, start_week: 1}]\nfacility_draws: [{name: Line draw, amount: 200, start_week: 2}]\nfacility_repayments: [{name: Line repay, amount: 80, start_week: 3}]",
            "scenarios: [{name: Debt stress, extra_payments: {2: 40}}]"
        ]),
        json!([
            "cash13",
            "opening_cash: 100\nweeks: 3\nfacility_limit: 500\nopening_drawn: 200\nfacility_rate: 0.052\nmin_cash: 80\nauto_draw: true\nsweep_surplus: true\nreceipts: [{name: Sales, amount: 60, start_week: 3}]\ndisbursements: [{name: Bill, amount: 40, start_week: 1}]\nfacility_draws: [{name: Line draw, amount: 100, start_week: 1}]\nfacility_repayments: [{name: Line repay, amount: 50, start_week: 2}]",
            "scenarios: [{name: Rate stress, extra_payments: {2: 90}}]"
        ]),
    ];
    weekly(&mut rows);
    current(&mut rows);
    delays(&mut rows);
    collections(&mut rows);
    actions(&mut rows);
    weekly_score_boundaries(&mut rows);
    weekly_scores(&mut rows);
    direct_scores(&mut rows);
    monthly(&mut rows);
    models::models(&mut rows);
    tax::schedules(&mut rows);
    tax::payment_plans(&mut rows);
    payroll::forecasts(&mut rows);
    payroll::events(&mut rows);
    payroll::dates(&mut rows);
    revenue_bridges(&mut rows);
    receipts(&mut rows);
    rows.push(json!(["fy-summary", {
        "2027-01":{"sales":10.5,"units":4},
        "2026-06":{"sales":-0.25,"units":2},
        "2026-07":{"sales":null,"units":7}
    }, null]));
    rows.push(json!([
        "pl-csv",
        "\u{feff}Account,Amount\nSales,\"$1,025.50\"\nCosts,(200)\nFees,-\n",
        null
    ]));
    rows
}
