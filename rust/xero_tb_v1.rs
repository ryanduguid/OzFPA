use std::collections::HashSet;
use std::path::Path;

use bigdecimal::BigDecimal;
use caseless::default_case_fold_str;
use jiff::civil::Date;

use crate::inputs::{parse_date, space};
use crate::xero_csv::{Row, quoted};

use super::{XeroReport, XeroRow};

pub(super) const COLUMNS: [&str; 10] = [
    "ReportDate",
    "Tenant",
    "Section",
    "AccountID",
    "AccountName",
    "AccountCode",
    "Debit",
    "Credit",
    "YTDDebit",
    "YTDCredit",
];

const PNL_SECTIONS: [&str; 9] = [
    "revenue",
    "income",
    "trading income",
    "other income",
    "expenses",
    "operating expenses",
    "other expenses",
    "cost of sales",
    "direct costs",
];

const BS_SECTIONS: [&str; 9] = [
    "assets",
    "bank",
    "current assets",
    "non-current assets",
    "fixed assets",
    "liabilities",
    "current liabilities",
    "non-current liabilities",
    "equity",
];

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub(super) fn is_candidate(fields: &[&str]) -> bool {
    fields == COLUMNS
        || fields.contains(&"YTDDebit")
        || fields.contains(&"YTDCredit")
        || (fields.contains(&"ReportDate") && fields.contains(&"AccountID"))
}

fn classify_section(section: &str, line: usize, path: &Path) -> Result<bool, String> {
    let folded = default_case_fold_str(section);
    if PNL_SECTIONS.contains(&folded.as_str()) {
        return Ok(true);
    }
    if BS_SECTIONS.contains(&folded.as_str()) {
        return Ok(false);
    }
    Err(format!(
        "unrecognised xero-tb-csv.v1 Section {} in row {line} of {}",
        quoted(section),
        path.display()
    ))
}

fn is_ascii_non_neg_decimal(raw: &str) -> bool {
    let mut parts = raw.split('.');
    let Some(int_part) = parts.next().filter(|s| !s.is_empty()) else {
        return false;
    };
    let frac_ok = match parts.next() {
        None => true,
        Some(frac) => !frac.is_empty() && frac.bytes().all(|b| b.is_ascii_digit()),
    };
    parts.next().is_none() && frac_ok && int_part.bytes().all(|b| b.is_ascii_digit())
}

fn non_neg_decimal(raw: &str, col: &str, line: usize, path: &Path) -> Result<BigDecimal, String> {
    if !is_ascii_non_neg_decimal(raw) {
        return Err(format!(
            "invalid xero-tb-csv.v1 {col} in row {line} of {}",
            path.display()
        ));
    }
    Ok(raw.parse().expect("validated ASCII non-negative decimal"))
}

fn decimal_to_f64(val: &BigDecimal, line: usize, path: &Path) -> Result<f64, String> {
    let raw: f64 = val.to_string().parse().unwrap_or(f64::INFINITY);
    if !raw.is_finite() {
        return Err(format!(
            "non-finite xero-tb-csv.v1 balance in row {line} of {}",
            path.display()
        ));
    }
    Ok(if raw == 0.0 { 0.0 } else { raw })
}

struct TbState<'a> {
    meta: Option<(Date, &'a str)>,
    seen_ids: HashSet<&'a str>,
    sum_dr: BigDecimal,
    sum_cr: BigDecimal,
    sum_ytd_dr: BigDecimal,
    sum_ytd_cr: BigDecimal,
}

impl<'a> TbState<'a> {
    fn check_identity(
        &mut self,
        day: Date,
        tenant: &'a str,
        account_id: &'a str,
        line: usize,
        path: &Path,
    ) -> Result<(), String> {
        if let Some((first_day, first_tenant)) = self.meta {
            if day != first_day {
                return Err(format!(
                    "multiple ReportDate values in xero-tb-csv.v1 row {line} of {}",
                    path.display()
                ));
            }
            if tenant != first_tenant {
                return Err(format!(
                    "multiple Tenant values in xero-tb-csv.v1 row {line} of {}",
                    path.display()
                ));
            }
        } else {
            self.meta = Some((day, tenant));
        }
        if !self.seen_ids.insert(account_id) {
            return Err(format!(
                "duplicate AccountID {} in xero-tb-csv.v1 row {line} of {}",
                quoted(account_id),
                path.display()
            ));
        }
        Ok(())
    }
}

fn trimmed_cell(row: &Row, idx: usize) -> &str {
    row.cells
        .get(idx)
        .map(|s| s.trim_matches(space))
        .unwrap_or_default()
}

fn require_cell<'a>(row: &'a Row, idx: usize, col: &str, path: &Path) -> Result<&'a str, String> {
    let val = trimmed_cell(row, idx);
    if val.is_empty() {
        return Err(format!(
            "missing xero-tb-csv.v1 {col} in row {} of {}",
            row.line,
            path.display()
        ));
    }
    Ok(val)
}

fn parse_row<'a>(row: &'a Row, path: &Path, state: &mut TbState<'a>) -> Result<XeroRow, String> {
    if row
        .cells
        .iter()
        .skip(COLUMNS.len())
        .any(|c| !c.trim_matches(space).is_empty())
    {
        return Err(format!(
            "extra fields in xero-tb-csv.v1 row {} of {}",
            row.line,
            path.display()
        ));
    }
    let date_raw = require_cell(row, 0, "ReportDate", path)?;
    let tenant = require_cell(row, 1, "Tenant", path)?;
    let section = require_cell(row, 2, "Section", path)?;
    let account_id = require_cell(row, 3, "AccountID", path)?;
    let account_name = require_cell(row, 4, "AccountName", path)?;
    let account_code = trimmed_cell(row, 5);
    let day = parse_date(date_raw).map_err(|_| {
        format!(
            "invalid xero-tb-csv.v1 ReportDate {} in row {} of {}",
            quoted(date_raw),
            row.line,
            path.display()
        )
    })?;
    let is_pnl = classify_section(section, row.line, path)?;
    let dr = non_neg_decimal(trimmed_cell(row, 6), "Debit", row.line, path)?;
    let cr = non_neg_decimal(trimmed_cell(row, 7), "Credit", row.line, path)?;
    let ytd_dr = non_neg_decimal(trimmed_cell(row, 8), "YTDDebit", row.line, path)?;
    let ytd_cr = non_neg_decimal(trimmed_cell(row, 9), "YTDCredit", row.line, path)?;
    let net = if is_pnl {
        &ytd_cr - &ytd_dr
    } else {
        &ytd_dr - &ytd_cr
    };
    let amount = decimal_to_f64(&net, row.line, path)?;
    state.check_identity(day, tenant, account_id, row.line, path)?;
    state.sum_dr += dr;
    state.sum_cr += cr;
    state.sum_ytd_dr += ytd_dr;
    state.sum_ytd_cr += ytd_cr;
    Ok(XeroRow {
        code: account_code.into(),
        account: account_name.into(),
        amount,
        tracking_option: String::new(),
    })
}

fn check_balances(state: &TbState<'_>, path: &Path) -> Result<(), String> {
    if state.sum_dr != state.sum_cr {
        return Err(format!(
            "xero-tb-csv.v1 movement Debit and Credit totals do not balance in {}",
            path.display()
        ));
    }
    if state.sum_ytd_dr != state.sum_ytd_cr {
        return Err(format!(
            "xero-tb-csv.v1 YTD Debit and Credit totals do not balance in {}",
            path.display()
        ));
    }
    Ok(())
}

pub(super) fn parse(
    rows: &[Row],
    fields: &[&str],
    path: &Path,
    tracking: bool,
) -> Result<XeroReport, String> {
    if tracking {
        return Err("tracking_comparison requires the standard P&L report layout".into());
    }
    if fields != COLUMNS {
        return Err(format!(
            "xero-tb-csv.v1 header must match exact column order {} in {}",
            COLUMNS.join(","),
            path.display()
        ));
    }
    if rows.is_empty() {
        return Err(format!("no rows parsed from {}", path.display()));
    }
    let mut state = TbState {
        meta: None,
        seen_ids: HashSet::with_capacity(rows.len()),
        sum_dr: BigDecimal::default(),
        sum_cr: BigDecimal::default(),
        sum_ytd_dr: BigDecimal::default(),
        sum_ytd_cr: BigDecimal::default(),
    };
    let mut parsed = Vec::with_capacity(rows.len());
    for row in rows {
        parsed.push(parse_row(row, path, &mut state)?);
    }
    check_balances(&state, path)?;
    let day = state.meta.expect("non-empty rows").0;
    let period = format!(
        "{} {} {}",
        day.day(),
        MONTHS[usize::from(day.month() as u8) - 1],
        day.year()
    );
    Ok(XeroReport {
        rows: parsed,
        period,
    })
}
