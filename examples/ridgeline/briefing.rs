// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

use au_fpa_pack::format_cash;
use serde_json::{Value, json};

const UNITS: &str = "model currency units";
const HORIZON: &str = "configured weekly horizon";
const FINAL: &str = "final configured forecast week";
const FIELDS: [(&str, &str, &str, &str); 6] = [
    (
        "min_cash",
        UNITS,
        HORIZON,
        "minimum of weekly ending_cash; excludes opening cash",
    ),
    (
        "min_week",
        "one-based forecast week",
        HORIZON,
        "first week at min_cash",
    ),
    (
        "first_negative_week",
        "one-based forecast week or null",
        HORIZON,
        "first week where ending_cash < 0",
    ),
    (
        "negative_weeks",
        "list of one-based forecast weeks, empty when none",
        HORIZON,
        "every week where ending_cash < 0",
    ),
    (
        "ending_cash",
        UNITS,
        FINAL,
        "ending_cash in the last weekly frame row",
    ),
    (
        "ending_cash_change",
        UNITS,
        FINAL,
        "scenario ending_cash minus baseline ending_cash",
    ),
];

pub(super) fn metrics() -> Value {
    FIELDS
        .into_iter()
        .map(|(name, unit, period, formula)| {
            (
                name.to_owned(),
                json!({"unit":unit,"period":period,"formula":formula}),
            )
        })
        .collect()
}

fn cash(amount: &Value) -> String {
    format_cash(amount.as_f64().unwrap())
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn assumptions(lines: &mut Vec<String>, changes: &Value) {
    if changes.as_object().unwrap().is_empty() {
        lines.push("Use the baseline amounts and receipt timing in cash13.yaml.".into());
        return;
    }
    for side in ["receipt", "disbursement"] {
        for change in changes[format!("{side}s")].as_array().unwrap() {
            let name = text(&change["name"]);
            let factor = change["amount_factor"].as_f64().unwrap();
            let delay = &change["delay_weeks"];
            if factor != 1.0 {
                lines.push(format!(
                    "{name}: use {}% of each baseline {side} amount.",
                    factor * 100.0
                ));
            }
            if delay != 0 {
                lines.push(format!(
                    "{name}: delay every named {side} by {delay} forecast weeks."
                ));
            }
        }
    }
    for key in ["add_receipts", "add_disbursements"] {
        for flow in changes[key].as_array().unwrap() {
            let frequency = match text(&flow["recurrence"]) {
                "biweekly" => "every two weeks",
                other => other,
            };
            lines.push(format!(
                "Add {}: {} model currency units, {frequency}, from forecast week {}.",
                text(&flow["name"]),
                cash(&flow["amount"]),
                flow["start_week"]
            ));
        }
    }
}

fn detail(lines: &mut Vec<String>, row: &Value) {
    lines.push(format!("\n## {}\n", text(&row["scenario"])));
    assumptions(lines, &row["changed_assumptions"]);
    let negative = match row["first_negative_week"].as_u64() {
        None => "Ending cash does not cross below zero in the horizon.".into(),
        Some(week) => format!("First forecast week with negative ending cash: {week}."),
    };
    lines.push(format!(
        "\nThe trough is {} in forecast week {}. {negative}",
        cash(&row["min_cash"]),
        row["min_week"]
    ));
    lines.push(format!("Ending cash changes by {} from the baseline. Review receipt timing and available liquidity before accepting this plan.",
                       cash(&row["ending_cash_change"])));
    for flow in row["one_off_receipts_beyond_horizon"].as_array().unwrap() {
        lines.push(format!(
            "Receipt {} of {} falls in week {}, beyond the horizon; it is not cancelled.",
            text(&flow["name"]),
            cash(&flow["amount"]),
            flow["week"]
        ));
    }
}

pub(super) fn decisions(pack: &Value) -> String {
    let mut lines = vec![
        "# Ridgeline weekly cash decisions\n".into(),
        format!(
            "Opening cash: {} model currency units. Horizon: {} forecast weeks.\n",
            cash(&pack["opening_cash"]),
            pack["horizon_weeks"]
        ),
        "| Scenario | Trough | Trough week | First negative week | Ending cash | Change vs base |"
            .into(),
        "|---|---:|---:|---:|---:|---:|".into(),
    ];
    let rows = pack["scenarios"].as_array().unwrap();
    for row in rows {
        let first = row["first_negative_week"]
            .as_u64()
            .map_or_else(|| "none".into(), |v| v.to_string());
        lines.push(format!(
            "| {} | {} | {} | {first} | {} | {} |",
            text(&row["scenario"]),
            cash(&row["min_cash"]),
            row["min_week"],
            cash(&row["ending_cash"]),
            cash(&row["ending_cash_change"])
        ));
    }
    for row in rows {
        detail(&mut lines, row);
    }
    lines.push(
        "\n## Metric dictionary\n\n| Metric | Unit | Period | Formula |\n|---|---|---|---|".into(),
    );
    for (name, unit, period, formula) in FIELDS {
        lines.push(format!("| {name} | {unit} | {period} | {formula} |"));
    }
    lines.push(format!("\n{}\n", text(&pack["boundary"])));
    lines.join("\n")
}

pub(super) fn liquidity(pack: &Value) -> String {
    let mut lines = vec![
        "# Ridgeline weekly cash constraints\n".into(),
        format!("Weekly ending-cash floor: {} model currency units. Horizon: {} weeks.\n",
                cash(&pack["floor"]),pack["horizon_weeks"]),
        "| Delay weeks | Hiring package | Unbuffered trough | Additional opening buffer | Rerun trough |".into(),
        "|---:|---|---:|---:|---:|".into(),
    ];
    let cells = pack["cells"].as_array().unwrap();
    for cell in cells {
        let hiring = if cell["hiring_package"] == true {
            "on"
        } else {
            "off"
        };
        lines.push(format!(
            "| {} | {hiring} | {} | {} | {} |",
            cell["delay_weeks"],
            cash(&cell["unbuffered"]["min_cash"]),
            cash(&cell["additional_opening_buffer"]),
            cash(&cell["buffered"]["min_cash"])
        ));
    }
    if let Some(receipt) = cells.last().unwrap()["one_off_receipts_beyond_horizon"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "Wholesale AR collection")
    {
        lines.push(format!("\nAt a five-week delay, the second wholesale collection moves to week {}, beyond the {}-week horizon. It remains a receipt assumption.",receipt["week"],pack["horizon_weeks"]));
    }
    lines.push(format!("\n{}\n", text(&pack["boundary"])));
    lines.join("\n")
}
