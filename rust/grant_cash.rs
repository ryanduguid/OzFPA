//! Grant decisions tied to the exact reviewed workpaper.
use std::collections::{BTreeMap, BTreeSet};

use bigdecimal::{BigDecimal, Zero};
use chrono::NaiveDate;
use indexmap::IndexMap;
use serde_json::{Value as Json, json};
use yaml_serde::Value;

use crate::{
    cash_inputs::{Check, day, document, fields, money, rows, text},
    depreciation_json::sha256,
    grant_liquidity::liquidity,
    restricted_cash,
};

pub(super) type Events<'a> = BTreeMap<NaiveDate, Vec<(Option<&'a str>, BigDecimal)>>;

struct Period {
    start: NaiveDate,
    end: NaiveDate,
}

fn validate_source(plan: &Value, source: &Value) -> Check<()> {
    let mut keys = vec![
        "schema_version",
        "entity",
        "currency",
        "start",
        "end",
        "opening_bank",
        "general_receipts",
        "general_spend",
        "funds",
        "commitment_plans",
    ];
    if plan.get("general_cash_plan").is_some() {
        keys.push("general_cash_plan");
    }
    fields(plan, &keys)?;
    if plan["schema_version"] != "grant-cash-plan.v1"
        || source["schema_version"].as_u64() != Some(1)
        || !matches!(text(source, "status")?, "REVIEW" | "RECONCILED")
    {
        return Err("Unsupported grant cash plan or workpaper");
    }
    if text(plan, "entity")? != text(source, "entity")?
        || plan["currency"] != "AUD"
        || source["currency"] != "AUD"
    {
        return Err("Entity and AUD currency must match the workpaper");
    }
    Ok(())
}

impl Period {
    fn validate(plan: &Value, source: &Value) -> Check<Self> {
        validate_source(plan, source)?;
        let start = day(plan, "start")?;
        let end = day(plan, "end")?;
        if start > end || day(source, "ledger_end")?.succ_opt() != Some(start) {
            return Err("Forecast must begin immediately after the workpaper period");
        }
        rows(source, "findings")?;
        if money(source, "ledger_total")?
            != money(source, "allocated_total")? + money(source, "unallocated_total")?
        {
            return Err("Source ledger tie-out does not agree");
        }
        Ok(Self { start, end })
    }

    fn event<'a>(
        &self,
        row: &'a Value,
        ids: &mut BTreeSet<&'a str>,
    ) -> Check<(NaiveDate, BigDecimal)> {
        if !ids.insert(text(row, "id")?) {
            return Err("Cash events require unique IDs");
        }
        text(row, "evidence")?;
        let date = day(row, "date")?;
        let amount = money(row, "amount")?;
        if !(self.start..=self.end).contains(&date) || amount <= 0 {
            return Err("Expected positive cash inside the forecast");
        }
        Ok((date, amount))
    }

    fn general(&self, plan: &Value, events: &mut Events<'_>) -> Check<()> {
        let mut receipts = BigDecimal::zero();
        let mut spend = BigDecimal::zero();
        let mut seen = BTreeSet::new();
        if plan.get("general_cash_plan").is_some() {
            for row in rows(plan, "general_cash_plan")? {
                fields(row, &["id", "date", "kind", "amount", "evidence"])?;
                let (date, value) = self.event(row, &mut seen)?;
                let change = match text(row, "kind")? {
                    "receipt" => {
                        receipts += &value;
                        value
                    }
                    "payment" => {
                        spend += &value;
                        -value
                    }
                    _ => return Err("Expected receipt or payment"),
                };
                events.entry(date).or_default().push((None, change));
            }
        }
        if receipts != money(plan, "general_receipts")? || spend != money(plan, "general_spend")? {
            return Err("General cash dates must cover receipts and spending exactly");
        }
        Ok(())
    }
}

struct Allocation<'a> {
    grant: &'a str,
    due: BigDecimal,
    eligible: bool,
}

type Allocations<'a> = IndexMap<&'a str, Allocation<'a>>;
type Balances<'a> = BTreeMap<&'a str, BigDecimal>;

fn movements(source: &Value) -> Check<Balances<'_>> {
    let mut funds = Balances::new();
    for row in rows(source, "funding_movements")? {
        let id = text(row, "grant_id")?;
        if funds
            .insert(id, money(row, "closing_cash_allocation")?)
            .is_some()
        {
            return Err("Duplicate source grant");
        }
    }
    Ok(funds)
}

fn eligible(row: &Value) -> bool {
    row["approved"] == "yes"
        && row["within_period"] == "yes"
        && text(row, "evidence").is_ok()
        && text(row, "source_evidence").is_ok()
}

fn allocations<'a>(source: &'a Value, funds: &Balances<'_>) -> Check<Allocations<'a>> {
    let mut entries = Allocations::new();
    let mut allocated = BigDecimal::zero();
    for row in rows(source, "allocation_evidence")? {
        let grant = text(row, "grant_id")?;
        let id = text(row, "allocation_id")?;
        let paid = money(row, "cash_allocated")?;
        let amount = money(row, "amount")?;
        allocated += &amount;
        let due = amount - &paid;
        if due < 0 || paid < 0 || !funds.contains_key(grant) {
            return Err("Invalid grant allocation or source cash paid");
        }
        if entries
            .insert(
                id,
                Allocation {
                    grant,
                    due,
                    eligible: eligible(row),
                },
            )
            .is_some()
        {
            return Err("Duplicate source allocation");
        }
    }
    if allocated != money(source, "allocated_total")? {
        return Err("Source allocation evidence does not match allocated expenditure");
    }
    Ok(entries)
}

fn commitments<'a>(
    plan: &Value,
    period: &Period,
    entries: &Allocations<'a>,
    events: &mut Events<'a>,
) -> Check<Balances<'a>> {
    let mut seen = BTreeSet::new();
    let mut payments = Balances::new();
    let mut spend = Balances::new();
    for row in rows(plan, "commitment_plans")? {
        fields(
            row,
            &[
                "id",
                "allocation_id",
                "date",
                "amount",
                "reviewed",
                "evidence",
            ],
        )?;
        let id = text(row, "allocation_id")?;
        let entry = entries
            .get(id)
            .filter(|item| item.eligible && row["reviewed"].as_bool() == Some(true))
            .ok_or("Plan only reviewed and evidenced in-period allocations")?;
        let (date, value) = period.event(row, &mut seen)?;
        *payments.entry(id).or_default() += &value;
        *spend.entry(entry.grant).or_default() += &value;
        events
            .entry(date)
            .or_default()
            .push((Some(entry.grant), -value));
    }
    for (id, entry) in entries {
        if entry.eligible && payments.get(id).unwrap_or(&BigDecimal::zero()) != &entry.due {
            return Err("Plans must cover approved unpaid allocations exactly");
        }
    }
    Ok(spend)
}

const FUND: &[&str] = &[
    "id",
    "opening_restricted",
    "expected_receipts",
    "renewal_date",
    "restriction_evidence",
    "allocation_evidence",
    "reviewed",
];

fn restrictions<'a>(
    plan: &'a Value,
    period: &Period,
    funds: &Balances<'_>,
    spend: &Balances<'_>,
    events: &mut Events<'a>,
) -> Check<Json> {
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for row in rows(plan, "funds")? {
        fields(row, FUND)?;
        let id = text(row, "id")?;
        let opening = money(row, "opening_restricted")?;
        if !seen.insert(id)
            || row["reviewed"].as_bool() != Some(true)
            || funds.get(id).is_none_or(|limit| &opening > limit)
        {
            return Err("Each grant needs one reviewed decision within its source allocation");
        }
        let mut ids = BTreeSet::new();
        let mut receipts = BigDecimal::zero();
        for receipt in rows(row, "expected_receipts")? {
            fields(receipt, &["id", "date", "amount", "evidence"])?;
            let (date, value) = period.event(receipt, &mut ids)?;
            receipts += &value;
            events.entry(date).or_default().push((Some(id), value));
        }
        result.push(json!({
            "id":id,"opening_restricted":opening.to_plain_string(),"receipts":receipts.to_plain_string(),
            "spend":spend.get(id).unwrap_or(&BigDecimal::zero()).to_plain_string(),
            "renewal_date":row["renewal_date"], "restriction_evidence":row["restriction_evidence"],
            "allocation_evidence":row["allocation_evidence"]
        }));
    }
    if seen.len() != funds.len() {
        return Err("Restriction decisions must cover every grant");
    }
    Ok(
        json!({"currency":"AUD","opening_cash":plan["opening_bank"],"general_receipts":plan["general_receipts"],
        "general_spend":plan["general_spend"],"funds":result}),
    )
}

/// Translate reviewed grant assumptions into restricted cash and dated balances.
///
/// # Errors
/// Returns an error on a workpaper digest, period, allocation or cash mismatch.
/// Unapproved or unevidenced commitments remain visible outside planned cash.
pub fn grant_cash(workpaper: &str, digest: &str, plan_json: &str) -> Check<Json> {
    if sha256(workpaper.as_bytes()) != digest {
        return Err("Grant workpaper digest does not match");
    }
    let source = document(workpaper)?;
    let plan = document(plan_json)?;
    let period = Period::validate(&plan, &source)?;
    let funds = movements(&source)?;
    let entries = allocations(&source, &funds)?;
    let mut events = Events::new();
    period.general(&plan, &mut events)?;
    let spend = commitments(&plan, &period, &entries, &mut events)?;
    let input = restrictions(&plan, &period, &funds, &spend, &mut events)?;
    let forecast = restricted_cash(&input.to_string())?;
    let liquidity = liquidity(&plan, events, period.start, period.end, &forecast)?;
    let outstanding: BigDecimal = entries.values().map(|a| &a.due).sum();
    let planned: BigDecimal = spend.values().sum();
    let unplanned: Vec<_> = entries
        .iter()
        .filter(|(_, a)| !a.eligible && !a.due.is_zero())
        .map(|(id, a)| {
            json!({"allocation_id":id, "amount":a.due.to_plain_string(),
               "reason":"Source approval, period or evidence remains unresolved"})
        })
        .collect();
    Ok(json!({
        "schema_version":"grant-cash-handoff.v1","entity":plan["entity"],"start":period.start,"end":period.end,
        "workpaper_sha256":digest,"plan_sha256":sha256(plan_json.as_bytes()),
        "workpaper_status":source["status"],"source_findings":source["findings"],
        "source_expenditure":source["allocated_total"],"source_funding_movements":source["funding_movements"],
        "known_unpaid_allocations":outstanding.to_plain_string(),"planned_commitment_cash":planned.to_plain_string(),
        "unplanned_commitments":unplanned,"planning_assumptions":plan,"forecast_input":input,
        "forecast":forecast,"liquidity":liquidity,
        "scope":"Cash scenario under supplied review decisions. Expected funding is not received funding. Unresolved allocations remain outside planned cash and visible here. No eligibility or income conclusion."
    }))
}
