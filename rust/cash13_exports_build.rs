use std::{io, path::Path};

use bigdecimal::BigDecimal;
use jiff::civil::Date;

use crate::{
    Config, Flow, PaygWithholder,
    gst::Cycle,
    xero_csv,
    xero_report::{self, XeroRow},
};

use super::{
    Accounts, Cash13Export, Cash13ExportBas, Cash13ExportFiles, Cash13ExportOptions,
    Cash13ExportReceipt, Cash13ExportTax, Cash13ExportTotal, Cash13TaxExport, Cash13TaxOptions,
    Cash13TaxPeriod, LedgerComparison, LoanSummary, PayrollSummary, ReceivablesPrediction,
    Supplements, aged_flows, amount, balance, balance_date_origin, compare_with_ledger, decimal,
    history, require_disjoint, schedules,
};

fn total(flows: &[Flow], label: &str) -> Result<Cash13ExportTotal, String> {
    let value = flows
        .iter()
        .map(|flow| decimal(flow.amount))
        .sum::<BigDecimal>();
    Ok(Cash13ExportTotal {
        count: flows.len(),
        total: amount(&value, label)?,
    })
}

/// Derive a forecast from local balance sheet, receivables and payables exports.
///
/// Matches the selected accounts by code or name. Overdue items land in week 1.
/// Optional BAS accounts use the original quarterly date on the reviewed calendar.
pub fn cash13_config_from_exports(
    options: Cash13ExportOptions<'_>,
) -> Result<Cash13Export, String> {
    Ok(cash13_config_from_exports_with_tax(options, &Cash13TaxOptions::default())?.weekly)
}

/// Set the BAS cycle and lodgment channel and optionally settle separate withholding accounts.
pub fn cash13_config_from_exports_with_tax(
    options: Cash13ExportOptions<'_>,
    tax: &Cash13TaxOptions,
) -> Result<Cash13TaxExport, String> {
    cash13_config_from_export_files(options, tax, &Cash13ExportFiles::default())
}

fn schedule_file<T: serde::de::DeserializeOwned>(
    path: &Path,
    label: &str,
) -> Result<Vec<T>, String> {
    let text = std::fs::read_to_string(path).map_err(|error| xero_csv::file_error(path, error))?;
    let value: yaml_serde::Value = yaml_serde::from_str(&text).map_err(|e| e.to_string())?;
    if !value
        .as_sequence()
        .is_some_and(|items| items.iter().all(yaml_serde::Value::is_mapping))
    {
        return Err(format!(
            "{label} file must contain a YAML list of schedules"
        ));
    }
    crate::inputs::untagged(value).map_err(|e| format!("{label}: {e}"))
}

/// Include payroll, loan and paid-history inputs alongside the opening balance and aged items.
pub fn cash13_config_from_export_files(
    options: Cash13ExportOptions<'_>,
    tax: &Cash13TaxOptions,
    files: &Cash13ExportFiles,
) -> Result<Cash13TaxExport, String> {
    let supplements = Supplements {
        payroll: files
            .payroll
            .as_deref()
            .map(|p| schedule_file(p, "payroll"))
            .transpose()?,
        loans: files
            .loans
            .as_deref()
            .map(|p| schedule_file(p, "loans"))
            .transpose()?,
        paid_invoices: files.paid_invoices.as_deref(),
        paid_receipts: files.paid_receipts.as_deref(),
        receivables_accounts: files.receivables_accounts.clone(),
        payables_accounts: files.payables_accounts.clone(),
    };
    from_exports(options, tax, supplements, |path| {
        std::fs::read_to_string(path)
    })
}

type HistoryPaths<'a> = (&'a Path, &'a Path, &'a Path);

fn validate_export_inputs<'a>(
    options: &Cash13ExportOptions<'a>,
    tax: &Cash13TaxOptions,
    extra: &Supplements<'a>,
) -> Result<(Date, Option<HistoryPaths<'a>>), String> {
    if options.bank_accounts.is_empty() {
        return Err("name at least one bank account in the balance sheet export".into());
    }
    if !(1..=52).contains(&options.weeks) {
        return Err("weeks must be between 1 and 52".into());
    }
    tax.bas_cycle
        .check_lodgment(tax.lodgment_channel, tax.december_agent_date)?;
    if tax.bas_cycle == Cycle::Monthly && tax.deferred_bas_payer {
        return Err("deferred_bas_payer cannot be True with a monthly BAS cycle".into());
    }
    if tax.paygw_withholder == Some(PaygWithholder::Large) {
        return Err("large withholders need explicit due dates".into());
    }
    let history = match (extra.paid_invoices, extra.paid_receipts) {
        (None, None) => None,
        (Some(paid), Some(received)) => Some((
            options
                .receivables
                .ok_or("paid_invoices and paid_receipts require a receivables export")?,
            paid,
            received,
        )),
        _ => return Err("paid_invoices and paid_receipts must be supplied together".into()),
    };
    for (accounts, path, kind) in [
        (
            &extra.receivables_accounts,
            options.receivables,
            "receivables",
        ),
        (&extra.payables_accounts, options.payables, "payables"),
    ] {
        if !accounts.is_empty() {
            if accounts.iter().any(|name| name.trim().is_empty()) {
                return Err(format!(
                    "{kind}_accounts cannot contain an empty or blank account code or name"
                ));
            }
            if path.is_none() {
                return Err(format!(
                    "{kind}_accounts needs an aged {kind} export to compare"
                ));
            }
        }
    }
    let balance_date = options
        .window_start
        .yesterday()
        .ok()
        .filter(|day| day.year() >= 1 && options.window_start.year() <= 9999)
        .ok_or("window_start must have a prior day in years 1 to 9999")?;
    Ok((balance_date, history))
}

fn add_opening_tax(
    rows: &[XeroRow],
    banks: &Accounts<'_>,
    options: &Cash13ExportOptions<'_>,
    tax: &Cash13TaxOptions,
    balance_date: Date,
    flows: (&mut Vec<Flow>, &mut Vec<Flow>, &mut Vec<String>),
) -> Result<(Option<Cash13ExportTax>, Option<Cash13ExportTax>), String> {
    let (receipts, disbursements, assumptions) = flows;
    let (bas, accounts) = if options.bas_accounts.is_empty() {
        (None, Accounts::new())
    } else {
        let (raw, accounts) = balance(rows, options.bas_accounts, "BAS account")?;
        require_disjoint(banks, &accounts, "bank_accounts and bas_accounts")?;
        let (bas, sentence) = tax.bas(
            options.bas_accounts,
            amount(&-raw, "BAS balance")?,
            balance_date,
            options.window_start,
            options.weeks,
        )?;
        bas.add_flow(receipts, disbursements);
        assumptions.push(sentence);
        (Some(bas), accounts)
    };
    let paygw = if tax.paygw_accounts.is_empty() {
        None
    } else {
        let (paygw, sentence) = tax.paygw(
            rows,
            banks,
            &accounts,
            balance_date,
            options.window_start,
            options.weeks,
        )?;
        paygw.add_flow(receipts, disbursements);
        assumptions.push(sentence);
        Some(paygw)
    };
    Ok((bas, paygw))
}

fn append_unscheduled_assumptions(
    assumptions: &mut Vec<String>,
    bas_assumption: usize,
    has_bas: bool,
    has_paygw: bool,
    has_payroll: bool,
    has_loans: bool,
) -> String {
    if !has_bas {
        assumptions.insert(
            bas_assumption,
            if has_paygw {
                "No BAS accounts were named, so the config holds no opening BAS payment.".into()
            } else {
                "No BAS accounts were named, so the config holds no GST or PAYG payment.".into()
            },
        );
    }
    let missing = match (has_payroll, has_loans) {
        (false, false) => {
            "Payroll, super guarantee and other recurring costs are not derived: these exports do not date them, so add them"
        }
        (true, false) => {
            "Loan repayments and other unscheduled recurring costs are not derived: add them"
        }
        (false, true) => {
            "Payroll, super guarantee and other unscheduled recurring costs are not derived: add them"
        }
        (true, true) => {
            "Other unscheduled recurring costs (such as rent, utilities and subscriptions) are not derived: add them"
        }
    };
    let missing = format!("{missing} to the config before relying on the forecast.");
    assumptions.push(missing.clone());
    missing
}

fn build_export_receipt(
    opening_cash: f64,
    window_start: Date,
    weeks: usize,
    receipts: &[Flow],
    disbursements: &[Flow],
    bas: &Option<Cash13ExportTax>,
    assumptions: Vec<String>,
) -> Result<Cash13ExportReceipt, String> {
    Ok(Cash13ExportReceipt {
        opening_cash,
        window_start,
        weeks,
        receipts: total(receipts, "receipts total")?,
        disbursements: total(disbursements, "disbursements total")?,
        bas: match bas {
            Some(Cash13ExportTax {
                period: Cash13TaxPeriod::QuarterEnd(day),
                due_date,
                amount,
                week,
            }) => Some(Cash13ExportBas {
                quarter_end: *day,
                due_date: *due_date,
                amount: *amount,
                week: *week,
            }),
            _ => None,
        },
        assumptions,
    })
}

type LoadedReceivables = (Vec<Flow>, Option<ReceivablesPrediction>, Option<BigDecimal>);

fn load_receivables(
    options: &Cash13ExportOptions<'_>,
    history: Option<(&Path, &Path, &Path)>,
    read: &mut impl FnMut(&Path) -> io::Result<String>,
    assumptions: &mut Vec<String>,
) -> Result<LoadedReceivables, String> {
    if let Some((open, paid, received)) = history {
        let (flows, summary, listed) = history::predict(
            open,
            paid,
            received,
            options.window_start,
            options.weeks,
            read,
            assumptions,
        )?;
        Ok((flows, Some(summary), Some(listed)))
    } else {
        let (flows, sentence, listed) = aged_flows(
            options.receivables,
            options.window_start,
            options.weeks,
            "receivables",
            "received",
            read,
        )?;
        assumptions.push(sentence);
        Ok((flows, None, listed))
    }
}

fn add_supplements(
    extra: &Supplements<'_>,
    options: &Cash13ExportOptions<'_>,
    tax: &Cash13TaxOptions,
    disbursements: &mut Vec<Flow>,
    assumptions: &mut Vec<String>,
) -> Result<(Option<PayrollSummary>, Option<LoanSummary>), String> {
    let payroll = extra
        .payroll
        .as_deref()
        .map(|items| {
            schedules::payroll(
                items,
                options.window_start,
                options.weeks,
                tax,
                disbursements,
                assumptions,
            )
        })
        .transpose()?;
    let loans = extra
        .loans
        .as_deref()
        .map(|items| {
            schedules::loans(
                items,
                options.window_start,
                options.weeks,
                disbursements,
                assumptions,
            )
        })
        .transpose()?;
    Ok((payroll, loans))
}

fn opening_assumptions(
    options: &Cash13ExportOptions<'_>,
    balance_date: Date,
    origin: &str,
) -> Vec<String> {
    vec![
        format!(
            "Opening cash is the balance sheet total of {} as at {balance_date} ({origin}), the day before window_start.",
            options.bank_accounts.join(", ")
        ),
        format!(
            "The forecast runs {} weeks from {}, with no facility limit and no \
             headroom buffer; set facility_limit and headroom_buffer in the config if the business has them.",
            options.weeks, options.window_start
        ),
        "Aged export due dates are read as YYYY-MM-DD or day first (DD/MM/YYYY).".into(),
    ]
}

type ExportExtras = (
    Option<PayrollSummary>,
    Option<LoanSummary>,
    Option<ReceivablesPrediction>,
);

fn finalize_export(
    opening_cash: f64,
    options: &Cash13ExportOptions<'_>,
    bas_assumption: usize,
    flows: (Vec<Flow>, Vec<Flow>, Vec<String>),
    taxes: (Option<Cash13ExportTax>, Option<Cash13ExportTax>),
    extras: ExportExtras,
    mut notes: Vec<String>,
) -> Result<Cash13TaxExport, String> {
    let ((receipts, disbursements, mut assumptions), (bas, paygw)) = (flows, taxes);
    let (payroll, loans, receivables_prediction) = extras;
    let has_paygw = paygw.is_some()
        || payroll
            .as_ref()
            .is_some_and(|p| p.payg_withholding_total > 0.0);
    let missing = append_unscheduled_assumptions(
        &mut assumptions,
        bas_assumption,
        bas.is_some(),
        has_paygw,
        payroll.is_some(),
        loans.is_some(),
    );
    let receipt = build_export_receipt(
        opening_cash,
        options.window_start,
        options.weeks,
        &receipts,
        &disbursements,
        &bas,
        assumptions,
    )?;
    if let Some(summary) = &payroll {
        notes.extend(schedules::paid_before_opening_notes(
            &summary.unresolved_due_dates,
            options.window_start,
        ));
    }
    let balance_date = options
        .window_start
        .yesterday()
        .map_err(|error| error.to_string())?;
    notes.push(format!(
        "When derived from exports as at {balance_date}: {missing}"
    ));
    let config = Config {
        opening_cash,
        weeks: options.weeks,
        receipts,
        disbursements,
        facility_limit: None,
        opening_drawn: 0.0,
        headroom_buffer: 0.0,
        facility_draws: Vec::new(),
        facility_repayments: Vec::new(),
        min_cash: None,
        auto_draw: false,
        sweep_surplus: false,
        min_liquidity: None,
        window_start: Some(options.window_start),
        notes,
    };
    Ok(Cash13TaxExport {
        weekly: Cash13Export { config, receipt },
        bas,
        paygw,
        payroll,
        loans,
        receivables_prediction,
    })
}

pub(crate) fn from_exports(
    options: Cash13ExportOptions<'_>,
    tax: &Cash13TaxOptions,
    extra: Supplements<'_>,
    mut read: impl FnMut(&Path) -> io::Result<String>,
) -> Result<Cash13TaxExport, String> {
    let (balance_date, history) = validate_export_inputs(&options, tax, &extra)?;
    let report = xero_report::read_report(options.balance_sheet, false, &mut read)?;
    let origin = balance_date_origin(
        &report.period,
        options.balance_sheet_date,
        balance_date,
        options.window_start,
    )?;
    let (cash, banks) = balance(&report.rows, options.bank_accounts, "bank account")?;
    let opening_cash = amount(&cash, "opening cash")?;
    let mut assumptions = opening_assumptions(&options, balance_date, origin);
    let (mut receipts, receivables_prediction, receivables_total) =
        load_receivables(&options, history, &mut read, &mut assumptions)?;
    let (mut disbursements, payment_assumption, payables_total) = aged_flows(
        options.payables,
        options.window_start,
        options.weeks,
        "payables",
        "paid",
        &mut read,
    )?;
    assumptions.push(payment_assumption);
    let bas_assumption = assumptions.len();
    let (bas, paygw) = add_opening_tax(
        &report.rows,
        &banks,
        &options,
        tax,
        balance_date,
        (&mut receipts, &mut disbursements, &mut assumptions),
    )?;
    let (payroll, loans) =
        add_supplements(&extra, &options, tax, &mut disbursements, &mut assumptions)?;
    let mut notes = Vec::new();
    for (accounts, listed, kind) in [
        (
            &extra.receivables_accounts,
            receivables_total,
            "receivables",
        ),
        (&extra.payables_accounts, payables_total, "payables"),
    ] {
        match compare_with_ledger(&report.rows, accounts, listed, kind, balance_date)? {
            Some(LedgerComparison::Recorded(sentence)) => assumptions.push(sentence),
            Some(LedgerComparison::Differs(sentence)) => {
                notes.push(sentence.clone());
                assumptions.push(sentence);
            }
            None => {}
        }
    }
    finalize_export(
        opening_cash,
        &options,
        bas_assumption,
        (receipts, disbursements, assumptions),
        (bas, paygw),
        (payroll, loans, receivables_prediction),
        notes,
    )
}
