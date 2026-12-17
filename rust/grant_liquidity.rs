//! Opening and end-of-day balances. Same-day movements are netted.
use bigdecimal::BigDecimal;
use chrono::NaiveDate;
use indexmap::IndexMap;
use serde_json::{Value as Json, json};
use yaml_serde::Value;

use crate::{
    cash_inputs::{Check, bounded, money, rows, text},
    grant_cash::Events,
};

type Funds<'a> = IndexMap<&'a str, BigDecimal>;

fn strings(values: &Funds<'_>) -> Json {
    values
        .iter()
        .map(|(id, value)| ((*id).to_owned(), Json::String(value.to_plain_string())))
        .collect()
}

fn available(bank: &BigDecimal, funds: &Funds<'_>) -> BigDecimal {
    // A grant deficit cannot release cash for unrestricted use.
    bank - funds.values().filter(|v| **v >= 0).sum::<BigDecimal>()
}

struct Position<'a> {
    bank: BigDecimal,
    funds: Funds<'a>,
    min_bank: BigDecimal,
    min_available: BigDecimal,
    minima: Funds<'a>,
    first: Option<NaiveDate>,
    timeline: Vec<Json>,
}

impl<'a> Position<'a> {
    fn opening(plan: &'a Value) -> Check<Self> {
        let bank = money(plan, "opening_bank")?;
        let mut funds = Funds::new();
        for row in rows(plan, "funds")? {
            funds.insert(text(row, "id")?, money(row, "opening_restricted")?);
        }
        Ok(Self {
            min_bank: bank.clone(),
            min_available: available(&bank, &funds),
            minima: funds.clone(),
            bank,
            funds,
            first: None,
            timeline: Vec::new(),
        })
    }

    fn record(&mut self, date: NaiveDate, basis: &str) {
        let free = available(&self.bank, &self.funds);
        let mut deficits = Vec::new();
        for (&key, value) in &self.funds {
            if value < &self.minima[key] {
                self.minima[key] = value.clone();
            }
            if value < &BigDecimal::default() {
                deficits.push(key);
            }
        }
        if self.first.is_none() && (free < 0 || !deficits.is_empty()) {
            self.first = Some(date);
        }
        if self.bank < self.min_bank {
            self.min_bank = self.bank.clone();
        }
        if free < self.min_available {
            self.min_available = free.clone();
        }
        self.timeline.push(json!({
            "date":date, "basis":basis, "bank_cash":self.bank.to_plain_string(),
            "available_cash":free.to_plain_string(), "fund_balances":strings(&self.funds),
            "underfunded_grants":deficits
        }));
    }

    fn finish(self, forecast: &Json) -> Check<Json> {
        let closing =
            |key: &str| bounded(forecast[key].as_str().ok_or("Missing closing cash")?, 15);
        if self.bank != closing("closing_cash")?
            || self.funds.values().sum::<BigDecimal>() != closing("restricted_allocation")?
        {
            return Err("Dated cash does not reconcile to the period-end forecast");
        }
        Ok(json!({
            "status":if self.first.is_some() {"SHORTFALL"} else {"NO_SHORTFALL"},
            "first_shortfall_date":self.first, "minimum_bank_cash":self.min_bank.to_plain_string(),
            "minimum_available_cash":self.min_available.to_plain_string(),
            "minimum_fund_balances":strings(&self.minima), "timeline":self.timeline,
            "scope":"Opening and end-of-day balances only; same-day flows are netted. Unplanned commitments remain excluded."
        }))
    }
}

pub(super) fn liquidity(
    plan: &Value,
    mut events: Events<'_>,
    start: NaiveDate,
    end: NaiveDate,
    forecast: &Json,
) -> Check<Json> {
    let mut balances = Position::opening(plan)?;
    balances.record(start, "opening");
    events.entry(end).or_default();
    for (date, changes) in events {
        for (grant, delta) in changes {
            balances.bank += &delta;
            if let Some(id) = grant {
                balances.funds[id] += delta;
            }
        }
        balances.record(date, "end_of_day");
    }
    balances.finish(forecast)
}

#[cfg(test)]
#[test]
fn closing_cash_and_allocations_must_both_match_the_schedule() {
    let plan = crate::cash_inputs::document(r#"{"opening_bank":"5","funds":[]}"#).unwrap();
    for (bank, funds) in [("4.99", "0"), ("5", "0.01")] {
        let closing = json!({"closing_cash":bank, "restricted_allocation":funds});
        assert!(Position::opening(&plan).unwrap().finish(&closing).is_err());
    }
}
