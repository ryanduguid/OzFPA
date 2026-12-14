use std::collections::BTreeSet;

use bigdecimal::{BigDecimal, RoundingMode, Zero};
use chrono::{Datelike, NaiveDate};

use crate::{
    Flow, PaygDueRule, PaygWithholder,
    gst::{Channel, Cycle, activity_statement_nominal},
    inputs::window_week,
    python_text::float_text,
    tax_dates::next_business_day,
    xero_csv::quoted,
    xero_report::{self, XeroRow},
};

use super::{Cash13ExportTax, Cash13TaxOptions, Cash13TaxPeriod};

// Keep each shortest decimal spelling exact until opposite balances have cancelled.
pub(super) fn decimal(value: f64) -> BigDecimal {
    float_text(value).parse().expect("finite decimal amount")
}

pub(super) fn two_places(value: BigDecimal) -> String {
    value
        .with_scale_round(2, RoundingMode::HalfEven)
        .to_plain_string()
}

pub(super) fn amount(total: &BigDecimal, label: &str) -> Result<f64, String> {
    total
        .to_string()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("{label} must be finite"))
}

pub(super) type Accounts<'a> = BTreeSet<(&'a str, &'a str)>;

pub(super) fn require_disjoint(
    left: &Accounts<'_>,
    right: &Accounts<'_>,
    names: &str,
) -> Result<(), String> {
    let overlap: Vec<_> = left
        .intersection(right)
        .map(|(code, name)| format!("({}, {})", quoted(code), quoted(name)))
        .collect();
    if !overlap.is_empty() {
        return Err(format!(
            "accounts cannot appear in both {names}: [{}]",
            overlap.join(", ")
        ));
    }
    Ok(())
}

pub(super) fn balance<'a>(
    rows: &'a [XeroRow],
    keys: &[&str],
    label: &str,
) -> Result<(BigDecimal, Accounts<'a>), String> {
    let mut total = BigDecimal::zero();
    let mut taken = BTreeSet::new();
    for key in keys {
        let hits: Vec<_> = rows
            .iter()
            .filter(|row| *key == row.code || *key == row.account)
            .collect();
        let identities: BTreeSet<_> = hits
            .iter()
            .map(|row| (row.code.as_str(), row.account.as_str()))
            .collect();
        let Some(identity) = identities.first() else {
            return Err(format!(
                "{label} {} is not an account code or name in the balance sheet export",
                quoted(key)
            ));
        };
        if identities.len() != 1 {
            let names: Vec<_> = identities
                .iter()
                .map(|(code, name)| format!("({}, {})", quoted(code), quoted(name)))
                .collect();
            return Err(format!(
                "{label} {} names {} accounts: [{}]",
                quoted(key),
                identities.len(),
                names.join(", ")
            ));
        }
        if !taken.insert(*identity) {
            return Err(format!(
                "{label} {} names an account already listed",
                quoted(key)
            ));
        }
        for row in hits {
            total += decimal(row.amount);
        }
    }
    Ok((total, taken))
}

impl Cash13ExportTax {
    pub(super) fn add_flow(&self, receipts: &mut Vec<Flow>, disbursements: &mut Vec<Flow>) {
        let Some(week) = self.week else { return };
        if self.amount == 0.0 {
            return;
        }
        let label = match self.period {
            Cash13TaxPeriod::QuarterEnd(day) => format!("BAS quarter ending {day}"),
            Cash13TaxPeriod::PeriodEnd(day) => format!("BAS month ending {day}"),
            Cash13TaxPeriod::AsAt(day) => format!(
                "Opening PAYG withholding as at {day} (due {})",
                self.due_date
            ),
        };
        let flows = if self.amount > 0.0 {
            disbursements
        } else {
            receipts
        };
        flows.push(Flow::once(label, self.amount.abs(), week));
    }

    pub(super) fn settlement(&self, weeks: usize) -> (&'static str, String) {
        let action = if self.amount > 0.0 {
            "paid"
        } else {
            "refunded and banked"
        };
        let end = if self.week.is_some() {
            ".".into()
        } else {
            format!(", after week {weeks}, so it is left out.")
        };
        (action, end)
    }
}

impl Cash13TaxOptions {
    pub(super) fn withholding_rule(&self, missing: &str) -> Result<PaygDueRule, String> {
        Ok(PaygDueRule {
            withholder: self.paygw_withholder.ok_or(missing)?,
            deferred_bas_payer: self.deferred_bas_payer,
            channel: self.lodgment_channel,
            december_agent_date: self.december_agent_date,
        })
    }

    fn bas_when(&self, day: NaiveDate, due_date: NaiveDate) -> String {
        match (self.bas_cycle, self.lodgment_channel) {
            (Cycle::Monthly, _) if self.december_agent_date && day.month() == 12 => {
                format!("December agent due date {due_date}")
            }
            (Cycle::Monthly, _) => format!("monthly due date {due_date}"),
            (_, Channel::Original) => {
                format!("original due date {due_date}, the earliest the rule allows")
            }
            (_, Channel::Online) => format!("online lodgment due date {due_date}"),
            (_, Channel::Agent) => format!("agent lodgment due date {due_date}"),
        }
    }

    pub(super) fn bas(
        &self,
        keys: &[&str],
        amount: f64,
        day: NaiveDate,
        start: NaiveDate,
        weeks: usize,
    ) -> Result<(Cash13ExportTax, String), String> {
        let monthly = self.bas_cycle == Cycle::Monthly;
        let (period, unit, prefix) = if monthly {
            (Cash13TaxPeriod::PeriodEnd(day), "month", "monthly ")
        } else {
            (Cash13TaxPeriod::QuarterEnd(day), "quarter", "")
        };
        if start.day() != 1 || (!monthly && !day.month().is_multiple_of(3)) {
            return Err(format!(
                "{prefix}BAS accounts need a balance sheet at a {unit} end; {day} is not one, so its BAS balance would mix 2 {unit}s"
            ));
        }
        let nominal = activity_statement_nominal(
            day.with_day(1).unwrap(),
            self.bas_cycle,
            self.lodgment_channel,
            self.december_agent_date,
        )?;
        let due_date = next_business_day(nominal)?;
        let tax = Cash13ExportTax {
            period,
            due_date,
            amount,
            week: window_week(due_date, start, weeks),
        };
        let names = keys.join(", ");
        let sentence = if amount == 0.0 {
            format!(
                "The balance of {names} is nil, so no {prefix}BAS is paid or refunded for the {unit} ending {day}."
            )
        } else {
            let (settled, end) = tax.settlement(weeks);
            let when = self.bas_when(day, due_date);
            format!(
                "The balance of {names} is the {unit}ly BAS for the {unit} ending {day}, {settled} on its {when}{end}"
            )
        };
        Ok((tax, sentence))
    }

    pub(super) fn paygw(
        &self,
        rows: &[XeroRow],
        banks: &Accounts<'_>,
        bas: &Accounts<'_>,
        day: NaiveDate,
        start: NaiveDate,
        weeks: usize,
    ) -> Result<(Cash13ExportTax, String), String> {
        let rule = self
            .withholding_rule("paygw_accounts requires paygw_withholder ('small' or 'medium')")?;
        let withholder = rule.withholder;
        let keys: Vec<_> = self.paygw_accounts.iter().map(String::as_str).collect();
        let (raw, accounts) = balance(rows, &keys, "PAYGW account")?;
        require_disjoint(bas, &accounts, "bas_accounts and paygw_accounts")?;
        require_disjoint(banks, &accounts, "bank_accounts and paygw_accounts")?;
        let due_date = rule.due_date(day)?;
        let amount = amount(&-raw, "PAYGW balance")?;
        let tax = Cash13ExportTax {
            period: Cash13TaxPeriod::AsAt(day),
            due_date,
            amount,
            week: window_week(due_date, start, weeks),
        };
        let names = keys.join(", ");
        let sentence = if amount == 0.0 {
            format!(
                "The balance of {names} is nil, so no opening PAYG withholding is paid or refunded as at {day}."
            )
        } else {
            let (settled, end) = tax.settlement(weeks);
            let category = if withholder == PaygWithholder::Small {
                "small"
            } else {
                "medium"
            };
            format!(
                "The balance of {names} is opening PAYG withholding as at {day}, {settled} on {due_date} ({category} withholder){end} Assumes the opening balance represents the current withholding period with no prior-period arrears."
            )
        };
        Ok((tax, sentence))
    }
}

pub(super) fn balance_date_origin(
    heading: &str,
    supplied: Option<NaiveDate>,
    required: NaiveDate,
    window_start: NaiveDate,
) -> Result<&'static str, String> {
    let (stated, origin) = if heading.is_empty() {
        let day = supplied.ok_or_else(|| format!(
            "the balance sheet export prints no date; give balance_sheet_date (--balance-sheet-date), \
             the day its balances are as at, which must be {required}, the day before window_start"
        ))?;
        (
            day,
            "supplied as balance_sheet_date; the export prints no date",
        )
    } else {
        let day = xero_report::printed_day(heading).ok_or_else(|| {
            let reason = if heading.split_whitespace().count() == 3 {
                "which is not a date".into()
            } else {
                format!("a period rather than a day; export it as at {required}")
            };
            format!(
                "the balance sheet export is headed {}, {reason}",
                quoted(heading)
            )
        })?;
        if let Some(date) = supplied
            && date != day
        {
            return Err(format!(
                "balance_sheet_date {date} conflicts with the balance sheet export, which is as at {day}"
            ));
        }
        (day, "the date the export prints")
    };
    if stated != required {
        return Err(format!(
            "the balance sheet is as at {stated}, but a window starting {window_start} needs balances as at {required}"
        ));
    }
    Ok(origin)
}
