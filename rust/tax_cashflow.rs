//! Monthly cash after dated Australian tax and super obligations.

use std::{collections::BTreeMap, fmt};

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use yaml_serde::Value;

use crate::depreciation_amount::Decimal;
use crate::gst::{self, Channel};
use crate::inputs::{date, non_null, parse};
use crate::monthly::{month_start, months};
use crate::payday_super::{self, PaydaySuperKind};
use crate::payg_instalments::{self, instalment_cycle};
use crate::payroll_due::{PaygDueRule, PaygWithholder, PayrollHolidayCalendar, payroll_dates};
use crate::tax_dates::next_business_day;

/// Exact cash, serialised as a decimal string so even large balances retain cents.
#[derive(Clone, Copy, Debug, Default)]
pub struct TaxCash {
    cents: i128,
    negative_zero: bool,
}

impl fmt::Display for TaxCash {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.cents < 0 || self.negative_zero {
            out.write_str("-")?;
        }
        let absolute = self.cents.abs();
        write!(out, "{}.{:02}", absolute / 100, absolute % 100)
    }
}

impl Serialize for TaxCash {
    fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        out.collect_str(self)
    }
}

impl TaxCash {
    /// Signed cents without a conversion through binary floating point.
    pub fn cents(&self) -> i128 {
        self.cents
    }

    fn read(text: &str, signed: bool) -> Result<Self, String> {
        let value = Decimal::parse(text).map_err(|_| "expected a finite decimal amount")?;
        if !signed && value.is_negative() {
            return Err("this obligation cannot be negative".into());
        }
        let (cents, negative_zero) = value
            .cash_cents()
            .ok_or("cash amount exceeds 28 digits including cents")?;
        Ok(Self {
            cents,
            negative_zero,
        })
    }

    fn from_yaml<'de, D: Deserializer<'de>>(input: D, signed: bool) -> Result<Self, D::Error> {
        let text = match Value::deserialize(input)? {
            Value::String(text) => text,
            Value::Number(n) if n.is_i64() || n.is_u64() => n.to_string(),
            _ => {
                return Err(D::Error::custom(
                    "use whole dollars or a quoted decimal amount",
                ));
            }
        };
        Self::read(&text, signed).map_err(D::Error::custom)
    }

    fn plus(self, other: Self) -> Result<Self, String> {
        // Each operand has at most 28 digits, so the sum fits in i128.
        let cents = self.cents + other.cents;
        if cents.abs() >= 10_i128.pow(28) {
            return Err("cash total exceeds 28 digits including cents".into());
        }
        Ok(Self {
            cents,
            negative_zero: self.negative_zero && other.negative_zero,
        })
    }

    fn negated(self) -> Self {
        Self {
            cents: -self.cents,
            negative_zero: self.cents == 0 && !self.negative_zero,
        }
    }
}

impl<'de> Deserialize<'de> for TaxCash {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        Self::from_yaml(input, true)
    }
}

fn payable<'de, D: Deserializer<'de>>(input: D) -> Result<TaxCash, D::Error> {
    TaxCash::from_yaml(input, false)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Withholding {
    #[serde(deserialize_with = "date")]
    payday: NaiveDate,
    #[serde(deserialize_with = "payable")]
    amount: TaxCash,
    #[serde(default = "medium")]
    withholder: PaygWithholder,
    #[serde(default)]
    deferred_bas_payer: bool,
    #[serde(default)]
    channel: Channel,
    #[serde(default)]
    december_agent_date: bool,
}

fn medium() -> PaygWithholder {
    PaygWithholder::Medium
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Super {
    #[serde(deserialize_with = "payable")]
    amount: TaxCash,
    #[serde(flatten)]
    terms: payday_super::Terms,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Payroll {
    month: String,
    jurisdiction: String,
    #[serde(deserialize_with = "payable")]
    amount: TaxCash,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Company {
    income_year: i32,
    category: String,
    #[serde(deserialize_with = "payable")]
    amount: TaxCash,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FbtReturn {
    fbt_year: i32,
    #[serde(default)]
    channel: Channel,
    amount: TaxCash,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FbtInstalment {
    quarter_end: String,
    #[serde(deserialize_with = "payable")]
    amount: TaxCash,
    #[serde(default = "deferred")]
    deferred_bas_payer: bool,
    #[serde(default)]
    channel: Channel,
    #[serde(default)]
    december_agent_date: bool,
}

fn deferred() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(deserialize_with = "non_null")]
    operating_cashflow: BTreeMap<String, TaxCash>,
    #[serde(default)]
    opening_cash: TaxCash,
    calendar: Option<PayrollHolidayCalendar>,
    bas_net_gst: Option<BTreeMap<String, f64>>,
    gst_assumptions: Option<gst::Assumptions>,
    #[serde(default, deserialize_with = "non_null")]
    payg_withholding: Vec<Withholding>,
    payg_instalments: Option<payg_instalments::Input>,
    #[serde(default, deserialize_with = "non_null")]
    payday_super: Vec<Super>,
    #[serde(default, deserialize_with = "non_null")]
    payroll_tax: Vec<Payroll>,
    #[serde(default, deserialize_with = "non_null")]
    company_tax: Vec<Company>,
    #[serde(default, deserialize_with = "non_null")]
    fbt_returns: Vec<FbtReturn>,
    #[serde(default, deserialize_with = "non_null")]
    fbt_instalments: Vec<FbtInstalment>,
}

/// Original deadline, adjusted deadline and cash date for a single payment or refund.
#[derive(Clone, Debug, Serialize)]
pub struct TaxObligation {
    pub obligation_type: &'static str,
    pub period_label: String,
    pub nominal_due_date: NaiveDate,
    pub due_date: NaiveDate,
    pub cash_date: NaiveDate,
    pub amount: TaxCash,
    pub jurisdiction: String,
    pub as_at: NaiveDate,
    pub source_citation: &'static str,
    pub source_url: &'static str,
    pub statutory_breach_risk: bool,
    pub notes: String,
}

type Source = (&'static str, &'static str, &'static str);
const BAS_URL: &str = "https://www.ato.gov.au/businesses-and-organisations/preparing-lodging-and-paying/business-activity-statements-bas/due-dates-for-lodging-and-paying-your-bas";
const BAS: Source = (
    "bas_gst",
    "A New Tax System (Goods and Services Tax) Act 1999 Div 31 & Div 33; TAA 1953 s 8AAZMB & Sch 1 s 388-52",
    BAS_URL,
);
const WITHHOLDING: Source = (
    "payg_withholding",
    "Taxation Administration Act 1953 Sch 1 s 16-75; s 8AAZMB & Sch 1 s 388-52",
    "https://www.ato.gov.au/law/view/document?docid=PAC/19530001/Sch1-16-75",
);
const INSTALMENT: Source = (
    "payg_instalment",
    "Taxation Administration Act 1953 Sch 1 s 45-61, s 45-110 & s 45-112; s 8AAZMB",
    "https://www.ato.gov.au/law/view/document?docid=PAC/19530001/Sch1-45-61",
);
const COMPANY: Source = (
    "company_tax",
    "Income Tax Assessment Act 1997 s 5-5; TAA 1953 s 8AAZMB; ATO lodgment program",
    "https://www.ato.gov.au/tax-and-super-professionals/for-tax-professionals/prepare-and-lodge/registered-agent-lodgment-program/due-dates-for-tax-returns-by-client-type/companies-and-super-funds",
);
const FBT_RETURN: Source = (
    "fbt_return",
    "Fringe Benefits Tax Assessment Act 1986 s 68 & s 90; TAA 1953 s 8AAZMB",
    "https://www.ato.gov.au/businesses-and-organisations/hiring-and-paying-your-workers/fringe-benefits-tax/fbt-registration-lodgment-payment-and-reporting/lodging-your-fbt-return-and-paying",
);
const FBT_INSTALMENT: Source = (
    "fbt_instalment",
    "Fringe Benefits Tax Assessment Act 1986 s 103; TAA 1953 s 8AAZMB & Sch 1 s 388-52",
    BAS_URL,
);
const TYPES: [&str; 8] = [
    BAS.0,
    WITHHOLDING.0,
    INSTALMENT.0,
    "payday_super",
    "payroll_tax",
    COMPANY.0,
    FBT_RETURN.0,
    FBT_INSTALMENT.0,
];

fn payroll_citation(state: &str) -> Result<&'static str, String> {
    Ok(match state {
        "NSW" => "Payroll Tax Act 2007 (NSW) s 9 & s 87",
        "VIC" => "Payroll Tax Act 2007 (Vic) s 9 & s 87",
        "QLD" => "Payroll Tax Act 1971 (Qld) s 59",
        "WA" => "Pay-roll Tax Assessment Act 2002 (WA) s 26; Interpretation Act 1984 (WA) s 61",
        "SA" => "Payroll Tax Act 2009 (SA) s 9 & s 87",
        "TAS" => {
            "Payroll Tax Act 2008 (Tas) s 9 & s 87; Acts Interpretation Act 1931 (Tas) s 29(3)"
        }
        "ACT" => "Payroll Tax Act 2011 (ACT) s 9 & s 87",
        "NT" => "Payroll Tax Act 2009 (NT) s 9 & s 87",
        _ => return Err(format!("unknown payroll jurisdiction {state}")),
    })
}

impl TaxObligation {
    fn new(
        (obligation_type, source_citation, source_url): Source,
        period_label: String,
        nominal_due_date: NaiveDate,
        due_date: NaiveDate,
        amount: TaxCash,
        as_at: NaiveDate,
    ) -> Self {
        Self {
            obligation_type,
            period_label,
            nominal_due_date,
            due_date,
            cash_date: due_date,
            amount,
            jurisdiction: "AU".into(),
            as_at,
            source_citation,
            source_url,
            statutory_breach_risk: false,
            notes: String::new(),
        }
    }

    fn order(&self) -> (NaiveDate, NaiveDate, &str, &str, &str) {
        (
            self.due_date,
            self.cash_date,
            self.obligation_type,
            &self.period_label,
            &self.jurisdiction,
        )
    }
}

fn add_bas_and_payg(input: &mut Input, rows: &mut Vec<TaxObligation>) -> Result<(), String> {
    if let Some(net) = input.bas_net_gst.take() {
        let assumptions = input.gst_assumptions.take().unwrap_or_default();
        for row in gst::schedule(net, assumptions)? {
            rows.push(TaxObligation::new(
                BAS,
                row.period_label,
                row.nominal_due_date,
                row.due_date,
                TaxCash::read(&crate::python_text::float_text(row.amount), true)?,
                gst::reviewed_until(),
            ));
        }
    } else if input.gst_assumptions.is_some() {
        return Err("gst_assumptions requires bas_net_gst".into());
    }
    for entry in std::mem::take(&mut input.payg_withholding) {
        let rule = PaygDueRule {
            withholder: entry.withholder,
            deferred_bas_payer: entry.deferred_bas_payer,
            channel: entry.channel,
            december_agent_date: entry.december_agent_date,
        };
        let nominal = rule.nominal(entry.payday)?;
        rows.push(TaxObligation::new(
            WITHHOLDING,
            entry.payday.to_string(),
            nominal,
            next_business_day(nominal)?,
            entry.amount,
            gst::reviewed_until(),
        ));
    }
    if let Some(spec) = input.payg_instalments.take() {
        for (nominal, row) in payg_instalments::schedule(spec, Some(true))? {
            rows.push(TaxObligation::new(
                INSTALMENT,
                row.quarter,
                nominal,
                row.due_date,
                TaxCash::read(&crate::python_text::float_text(row.amount), false)?,
                gst::reviewed_until(),
            ));
        }
    }
    Ok(())
}

fn add_super_and_payroll(input: &mut Input, rows: &mut Vec<TaxObligation>) -> Result<(), String> {
    let calendar = payday_super::calendar(input.calendar.as_ref())?;
    for entry in std::mem::take(&mut input.payday_super) {
        let d = entry.terms.deadline(calendar)?;
        let mut row = TaxObligation::new(
            ("payday_super", d.source_citation, d.source_url),
            d.payday.to_string(),
            d.due_date,
            d.due_date,
            entry.amount,
            d.as_at,
        );
        row.cash_date = d.resubmitted_on.unwrap_or(d.cash_initiation_date);
        row.statutory_breach_risk = d.statutory_breach_risk;
        row.notes = "Statutory obligation is receipt by the super fund with sufficient allocation information.".into();
        if d.kind == PaydaySuperKind::InitialContribution {
            row.notes
                .push_str(" 20-business-day initial-contribution period applied.");
        }
        if d.rejected_payment {
            row.notes
                .push_str(" Rejected or returned payment does not extend the statutory due date.");
        }
        rows.push(row);
    }
    for entry in std::mem::take(&mut input.payroll_tax) {
        let state = entry.jurisdiction.trim().to_uppercase();
        let citation = payroll_citation(&state)?;
        let (nominal, due, reviewed, url) = payroll_dates(&state, month_start(&entry.month)?)?;
        let mut row = TaxObligation::new(
            ("payroll_tax", citation, url),
            entry.month,
            nominal,
            due,
            entry.amount,
            reviewed,
        );
        row.jurisdiction = state;
        rows.push(row);
    }
    Ok(())
}

fn add_company_tax(input: &mut Input, rows: &mut Vec<TaxObligation>) -> Result<(), String> {
    for entry in std::mem::take(&mut input.company_tax) {
        let year = entry.income_year;
        let (nominal, reviewed) = crate::income_tax::company_date(year, &entry.category)?;
        let label = format!("{}-{:02}", year - 1, year % 100);
        rows.push(TaxObligation::new(
            COMPANY,
            label,
            nominal,
            next_business_day(nominal)?,
            entry.amount,
            reviewed,
        ));
    }
    Ok(())
}

fn add_fbt(input: &mut Input, rows: &mut Vec<TaxObligation>) -> Result<(), String> {
    for entry in std::mem::take(&mut input.fbt_returns) {
        let (nominal, reviewed) = crate::fbt::return_date(entry.fbt_year, entry.channel)?;
        rows.push(TaxObligation::new(
            FBT_RETURN,
            entry.fbt_year.to_string(),
            nominal,
            next_business_day(nominal)?,
            entry.amount,
            reviewed,
        ));
    }
    for entry in std::mem::take(&mut input.fbt_instalments) {
        let month = month_start(&entry.quarter_end)?;
        if !month.month().is_multiple_of(3) {
            return Err("fbt_instalment quarter_end must end a quarter".into());
        }
        let cycle = instalment_cycle(
            entry.deferred_bas_payer,
            entry.channel,
            entry.december_agent_date,
        )?;
        let nominal = gst::activity_statement_nominal(
            month,
            cycle,
            entry.channel,
            entry.december_agent_date,
        )?;
        rows.push(TaxObligation::new(
            FBT_INSTALMENT,
            gst::quarter_label(month),
            nominal,
            next_business_day(nominal)?,
            entry.amount,
            gst::reviewed_until(),
        ));
    }
    Ok(())
}

fn obligations(mut input: Input) -> Result<Vec<TaxObligation>, String> {
    let mut rows = Vec::new();
    add_bas_and_payg(&mut input, &mut rows)?;
    add_super_and_payroll(&mut input, &mut rows)?;
    add_company_tax(&mut input, &mut rows)?;
    add_fbt(&mut input, &mut rows)?;
    rows.sort_by(|left, right| left.order().cmp(&right.order()));
    Ok(rows)
}

/// Monthly payments are positive. Refunds increase cash.
#[derive(Debug, Serialize)]
pub struct TaxPeriod {
    pub operating_cashflow: TaxCash,
    #[serde(flatten)]
    pub taxes: BTreeMap<&'static str, TaxCash>,
    pub total_tax_cashflow: TaxCash,
    pub net_cashflow_after_tax: TaxCash,
    pub closing_cash: TaxCash,
    pub fy_label: String,
    pub fy_quarter: String,
}

/// All obligations are retained, including payments outside the cash forecast.
#[derive(Debug, Serialize)]
pub struct TaxCashflowOverlay {
    pub periods: BTreeMap<String, TaxPeriod>,
    pub obligations: Vec<TaxObligation>,
    pub unmapped_obligations: Vec<TaxObligation>,
}

type TaxBuckets = BTreeMap<String, BTreeMap<&'static str, TaxCash>>;

fn bucket_obligations(
    operating: &BTreeMap<String, TaxCash>,
    obligations: &[TaxObligation],
) -> Result<(TaxBuckets, Vec<TaxObligation>), String> {
    let mut unmapped = Vec::new();
    let mut buckets = TaxBuckets::new();
    for item in obligations {
        let month = item.cash_date.format("%Y-%m").to_string();
        if operating.contains_key(&month) {
            let amount = buckets
                .entry(month)
                .or_default()
                .entry(item.obligation_type)
                .or_default();
            *amount = amount.plus(item.amount)?;
        } else {
            unmapped.push(item.clone());
        }
    }
    Ok((buckets, unmapped))
}

/// Apply dated tax payments to consecutive months of operating cash flow.
/// Quote fractional cash inputs. BAS and PAYG instalments use the existing
/// numeric schedules and are rounded once per resulting obligation.
pub fn build_tax_cashflow_overlay(config: &str) -> Result<TaxCashflowOverlay, String> {
    let mut input: Input = parse(config)?;
    let operating = std::mem::take(&mut input.operating_cashflow);
    if operating.is_empty() {
        return Err("operating_cashflow needs at least one month".into());
    }
    months(&operating, true)?;
    let mut running = input.opening_cash;
    let obligations = obligations(input)?;
    let (mut buckets, unmapped_obligations) = bucket_obligations(&operating, &obligations)?;
    let mut periods = BTreeMap::new();
    for (month, operating_cashflow) in operating {
        let day = month_start(&month)?;
        let mut taxes = buckets.remove(&month).unwrap_or_default();
        let mut total = TaxCash::default();
        for key in TYPES {
            total = total.plus(*taxes.entry(key).or_default())?;
        }
        let net = operating_cashflow.plus(total.negated())?;
        running = running.plus(net)?;
        periods.insert(
            month,
            TaxPeriod {
                operating_cashflow,
                taxes,
                total_tax_cashflow: total,
                net_cashflow_after_tax: net,
                closing_cash: running,
                fy_quarter: crate::fy_quarter_label(day),
                fy_label: crate::fy_label(day),
            },
        );
    }
    Ok(TaxCashflowOverlay {
        periods,
        obligations,
        unmapped_obligations,
    })
}
