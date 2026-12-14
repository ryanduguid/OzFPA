//! Remove a sold unit from a saved forecast and calculate leverage.

use std::collections::BTreeSet;

use num_bigint::{BigInt, Sign};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;

use crate::{
    divestiture_amount::{AMOUNT_SCALE, exact, rounded, subnormal_units, unsupported},
    forecast_review::{Frame, Number},
    inputs::magnitude,
};

const CASH_COLUMNS: [&str; 13] = [
    "revenue",
    "gross_profit",
    "opex",
    "ebitda",
    "da",
    "interest",
    "pretax_income",
    "tax",
    "net_income",
    "capex",
    "operating_cash_flow",
    "free_cash_flow",
    "change_in_cash",
];
const OTHER_AMOUNTS: [&str; 5] = [
    "wc_cash_impact",
    "principal",
    "ending_cash",
    "bad_debts",
    "cogs",
];

fn number(raw: &RawValue, label: &str) -> Result<Number, String> {
    Number::parse(raw).ok_or_else(|| unsupported(label))
}

fn read_number(raw: &RawValue, label: &str) -> Result<f64, String> {
    number(raw, label)?
        .finite()
        .ok_or_else(|| unsupported(label))
}

// A supplied null is evidence to validate, while an omitted amount can default to zero.
fn supplied<'de, D: Deserializer<'de>>(value: D) -> Result<Option<&'de RawValue>, D::Error> {
    <&RawValue>::deserialize(value).map(Some)
}

fn check_shape(frame: &Frame<'_>) -> Result<(), String> {
    if frame.index.len() != frame.rows.len()
        || frame
            .rows
            .iter()
            .any(|row| row.len() != frame.columns.len())
    {
        return Err("forecast needs one row per index and one value per column".into());
    }
    let mut names = BTreeSet::new();
    if frame.columns.iter().any(|column| !names.insert(column)) {
        return Err("forecast has duplicate column names".into());
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LeverageInput<'a> {
    #[serde(borrow)]
    forecast: Frame<'a>,
    #[serde(borrow)]
    debt_balance: &'a RawValue,
    #[serde(borrow, default, deserialize_with = "supplied")]
    cash: Option<&'a RawValue>,
}

/// Calculate net debt over annualised EBITDA from an ordered JSON forecast.
/// A missing ratio means the forecast is empty or EBITDA sums to exactly zero.
pub fn net_debt_to_ebitda(config: &str) -> Result<Option<f64>, String> {
    let input: LeverageInput<'_> = serde_json::from_str(config).map_err(|e| e.to_string())?;
    let mut net_debt = exact(number(input.debt_balance, "debt_balance")?);
    if let Some(cash) = input.cash {
        net_debt -= exact(number(cash, "cash")?);
    }
    let net_debt = rounded(&net_debt, 1, AMOUNT_SCALE, "net debt")?;
    let forecast = input.forecast;
    check_shape(&forecast)?;
    if forecast.rows.is_empty() {
        return Ok(None);
    }
    let ebitda = forecast
        .columns
        .iter()
        .position(|name| name == "ebitda")
        .ok_or("missing forecast ebitda")?;
    let mut sum = BigInt::from(0);
    for row in &forecast.rows {
        sum += exact(number(row[ebitda], "ebitda")?);
    }
    if sum.sign() == Sign::NoSign {
        return Ok(None);
    }
    let ebitda = rounded(
        &(sum * 12),
        forecast.rows.len(),
        AMOUNT_SCALE,
        "annualized EBITDA",
    )?;
    let leverage = net_debt / ebitda;
    if !leverage.is_finite() {
        Err(unsupported("leverage"))
    } else if leverage == 0.0 && net_debt != 0.0 {
        Err("leverage is below the supported numeric range".into())
    } else {
        Ok(Some(leverage))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CarveoutInput<'a> {
    #[serde(borrow)]
    revenue: &'a RawValue,
    #[serde(borrow)]
    gross_profit: &'a RawValue,
    #[serde(borrow)]
    opex: &'a RawValue,
    #[serde(borrow, default, deserialize_with = "supplied")]
    da: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "supplied")]
    capex: Option<&'a RawValue>,
}

struct Carveout {
    revenue: f64,
    gross_profit: f64,
    opex: f64,
    da: f64,
    capex: f64,
}

impl CarveoutInput<'_> {
    fn checked(self) -> Result<Carveout, String> {
        let read = |value: Option<&RawValue>, label| -> Result<f64, String> {
            let amount = value
                .map(|raw| read_number(raw, label))
                .transpose()?
                .unwrap_or_default();
            magnitude(amount, label)?;
            Ok(amount)
        };
        Ok(Carveout {
            revenue: read(Some(self.revenue), "revenue")?,
            gross_profit: read(Some(self.gross_profit), "gross_profit")?,
            opex: read(Some(self.opex), "opex")?,
            da: read(self.da, "da")?,
            capex: read(self.capex, "capex")?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DivestmentInput<'a> {
    #[serde(borrow)]
    forecast: Frame<'a>,
    #[serde(borrow)]
    carve_out: CarveoutInput<'a>,
    sale_month: i64,
    #[serde(borrow)]
    proceeds: &'a RawValue,
    #[serde(borrow)]
    annual_rate: &'a RawValue,
    #[serde(borrow)]
    tax_rate: &'a RawValue,
}

/// A recalculated amount or a value carried through from the saved forecast.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(untagged)]
pub enum ForecastCell<'a> {
    Raw(&'a RawValue),
    Amount(f64),
}

impl ForecastCell<'_> {
    fn finite(self, label: &str) -> Result<f64, String> {
        match self {
            Self::Raw(raw) => read_number(raw, label),
            Self::Amount(value) if value.is_finite() => Ok(value),
            Self::Amount(_) => Err(unsupported(label)),
        }
    }
}

/// Transformed forecast in the same column and period order as the input.
#[derive(Debug, Serialize)]
pub struct DivestedForecast<'a> {
    pub monthly_index: bool,
    pub index: Vec<String>,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<ForecastCell<'a>>>,
}

impl DivestedForecast<'_> {
    fn column(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|column| column == name)
    }

    fn require(&self, name: &str) -> Result<usize, String> {
        self.column(name)
            .ok_or_else(|| format!("missing forecast {name}"))
    }

    fn ensure_column(&mut self, name: &str) -> usize {
        if let Some(index) = self.column(name) {
            return index;
        }
        let index = self.columns.len();
        self.columns.push(name.into());
        for row in &mut self.rows {
            row.push(ForecastCell::Amount(f64::NAN));
        }
        index
    }

    fn finite_columns(
        &mut self,
        names: impl IntoIterator<Item = &'static str>,
    ) -> Result<(), String> {
        for name in names {
            if let Some(index) = self.column(name) {
                for row in &mut self.rows {
                    row[index] = ForecastCell::Amount(row[index].finite(name)?);
                }
            }
        }
        Ok(())
    }

    fn sale_columns(&mut self) -> Result<SaleColumns, String> {
        Ok(SaleColumns {
            gp: self.require("gross_profit")?,
            opex: self.require("opex")?,
            da: self.require("da")?,
            capex: self.require("capex")?,
            interest: self.require("interest")?,
            wc: self.require("wc_cash_impact")?,
            principal: self.require("principal")?,
            revenue: self.require("revenue")?,
            bad_debts: self.column("bad_debts"),
            cogs: self.column("cogs"),
            targets: CASH_COLUMNS.map(|name| self.ensure_column(name)),
        })
    }

    fn apply_sale(
        &mut self,
        month: usize,
        unit: Carveout,
        saved: f64,
        rate: f64,
    ) -> Result<(), String> {
        let cols = self.sale_columns()?;
        for row in &mut self.rows[month..] {
            divest_row(row, &cols, &unit, saved, rate)?;
        }
        Ok(())
    }
}

fn divest_row(
    row: &mut [ForecastCell<'_>],
    cols: &SaleColumns,
    unit: &Carveout,
    saved: f64,
    rate: f64,
) -> Result<(), String> {
    // Keep positive zero when a tax base or interest expense has no positive remainder.
    let positive = |value| if value > 0.0 { value } else { 0.0 };
    let gross_profit = row[cols.gp].finite("gross_profit")? - unit.gross_profit;
    let opex = row[cols.opex].finite("opex")? - unit.opex;
    let da = row[cols.da].finite("da")? - unit.da;
    let capex = row[cols.capex].finite("capex")? - unit.capex;
    let bad_debts = cols
        .bad_debts
        .map(|index| row[index].finite("bad_debts"))
        .transpose()?
        .unwrap_or_default();
    let ebitda = gross_profit - opex - bad_debts;
    let interest = positive(row[cols.interest].finite("interest")? - saved);
    let pretax = ebitda - da - interest;
    let tax = positive(pretax) * rate;
    let net_income = pretax - tax;
    let ocf = net_income + da + row[cols.wc].finite("wc_cash_impact")?;
    let fcf = ocf - capex;
    let change = fcf - row[cols.principal].finite("principal")?;
    let revenue = row[cols.revenue].finite("revenue")? - unit.revenue;
    let values = [
        revenue,
        gross_profit,
        opex,
        ebitda,
        da,
        interest,
        pretax,
        tax,
        net_income,
        capex,
        ocf,
        fcf,
        change,
    ];
    for (target, value) in cols.targets.into_iter().zip(values) {
        row[target] = ForecastCell::Amount(value);
    }
    if let Some(index) = cols.cogs {
        let amount = row[index].finite("cogs")? - (unit.revenue - unit.gross_profit);
        row[index] = ForecastCell::Amount(amount);
    }
    Ok(())
}

struct SaleColumns {
    gp: usize,
    opex: usize,
    da: usize,
    capex: usize,
    interest: usize,
    wc: usize,
    principal: usize,
    revenue: usize,
    bad_debts: Option<usize>,
    cogs: Option<usize>,
    targets: [usize; 13],
}

fn prepare_divestment(frame: Frame<'_>) -> Result<DivestedForecast<'_>, String> {
    if frame.columns.iter().any(|name| name == "tax_paid") {
        return Err("divest recomputes tax month by month and cannot follow an income-year tax provision (income_tax); run the divestiture on a forecast without income_tax".into());
    }
    check_shape(&frame)?;
    let Frame {
        monthly_index,
        index,
        columns,
        rows,
    } = frame;
    let rows = rows
        .into_iter()
        .map(|row| row.into_iter().map(ForecastCell::Raw).collect())
        .collect();
    let mut result = DivestedForecast {
        monthly_index,
        index,
        columns,
        rows,
    };
    result.finite_columns(CASH_COLUMNS.into_iter().chain(OTHER_AMOUNTS))?;
    Ok(result)
}

/// Remove a business unit after the chosen number of retained months.
/// Input is JSON with the ordered table used by the forecast review command.
pub fn divest(config: &str) -> Result<DivestedForecast<'_>, String> {
    let input: DivestmentInput<'_> = serde_json::from_str(config).map_err(|e| e.to_string())?;
    let mut result = prepare_divestment(input.forecast)?;
    let unit = input.carve_out.checked()?;
    let tax = read_number(input.tax_rate, "tax_rate")?;
    let count = result.rows.len();
    let month = usize::try_from(input.sale_month)
        .ok()
        .filter(|&n| n <= count)
        .ok_or("sale_month must be within the forecast horizon")?;
    let proceeds = exact(number(input.proceeds, "proceeds")?);
    let annual_rate = exact(number(input.annual_rate, "annual_rate")?);
    let saved = rounded(
        &(proceeds * annual_rate),
        12,
        2 * AMOUNT_SCALE,
        "monthly interest saved",
    )?;
    let first = result.rows.first().ok_or("empty forecast")?;
    let end = result.require("ending_cash")?;
    let change = result.require("change_in_cash")?;
    let mut cash = subnormal_units(first[end].finite("ending_cash")?)
        - subnormal_units(first[change].finite("change_in_cash")?);
    rounded(&cash, 1, AMOUNT_SCALE, "opening cash")?;

    if month < count {
        let mut used: BTreeSet<_> = result.index[..month].iter().collect();
        if result.index[month..]
            .iter()
            .any(|label| !used.insert(label))
        {
            return Err("forecast has duplicate labels in the sale periods".into());
        }
        result.apply_sale(month, unit, saved, tax)?;
        result.finite_columns(CASH_COLUMNS)?;
    }
    for row in &mut result.rows {
        cash += subnormal_units(row[change].finite("change_in_cash")?);
        row[end] = ForecastCell::Amount(rounded(&cash, 1, AMOUNT_SCALE, "ending_cash")?);
    }
    result.finite_columns(["cogs"])?;
    Ok(result)
}
