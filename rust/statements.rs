//! Profit and loss, cash flow and an independently rolled balance sheet.

use std::collections::BTreeMap;

use chrono::{Datelike, Months, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::MonthlyTable;
use crate::capital::{FLOW_TOLERANCE, check_gap};
use crate::entity::Entity;
use crate::gst::{Assumptions, Calendar};
use crate::inputs::{non_null, parse};
use crate::model::{Cash, amount};
use crate::monthly::month_start;
use crate::schedules::{Month, Projection, Row, numbers};
use crate::score::sum;
use crate::settlement::{Event, grouped, settle};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    entity: Entity,
    gst: Option<Assumptions>,
    #[serde(default, deserialize_with = "non_null")]
    payroll: Vec<Event>,
}

/// The balance sheet starts one month before the other statements.
#[derive(Debug, Default, Serialize)]
pub struct ThreeWayForecast {
    pub profit_and_loss: MonthlyTable,
    pub balance_sheet: MonthlyTable,
    pub cash_flow: MonthlyTable,
}

#[derive(Default)]
struct Gst {
    calendar: Option<Calendar>,
    due: BTreeMap<String, f64>,
    sales_rate: f64,
    purchases_rate: f64,
    ar_tax: f64,
    ap_tax: f64,
    payable_change: f64,
    cash_change: f64,
}

impl Gst {
    fn new(input: Option<Assumptions>, cfg: &Entity, before: NaiveDate) -> Result<Self, String> {
        let opening = &cfg.opening_balances;
        let Some(assumptions) = input else {
            if opening.gst_payable != 0.0 {
                return Err("opening GST payable needs GST assumptions".into());
            }
            return Ok(Self::default());
        };
        if cfg.working_capital.bad_debt_share > 0.0 {
            return Err("GST on bad debts is not modelled".into());
        }
        let calendar = Calendar::new(assumptions)?;
        let sales_rate = calendar.rate * calendar.gst.taxable_sales_pct;
        let purchases_rate = calendar.rate * calendar.gst.creditable_purchases_pct;
        let mut gst = Self {
            calendar: Some(calendar),
            sales_rate,
            purchases_rate,
            ar_tax: opening.ar * sales_rate,
            ap_tax: opening.ap * purchases_rate,
            ..Self::default()
        };
        if opening.gst_payable != 0.0 {
            gst.post(before, opening.gst_payable)?;
        }
        Ok(gst)
    }

    fn post(&mut self, month: NaiveDate, amount: f64) -> Result<(), String> {
        if let Some(payment) = self.calendar.as_mut().unwrap().post(month, amount)? {
            // A delayed December return and January's return can fall together.
            let key = payment.due_date.format("%Y-%m").to_string();
            let due = self.due.entry(key).or_default();
            let total = *due + payment.amount;
            check_gap([*due, payment.amount, -total], "GST payments")?;
            *due = total;
        }
        Ok(())
    }

    fn advance(&mut self, key: &str, m: &Month, capex: f64) -> Result<f64, String> {
        let Some(calendar) = &self.calendar else {
            return Ok(0.0);
        };
        let purchases = m.wc.purchases.unwrap_or(m.cogs + m.wc.d_inventory);
        let output = m.revenue * calendar.gst.taxable_sales_pct * calendar.rate;
        let input =
            (purchases + m.opex + capex) * calendar.gst.creditable_purchases_pct * calendar.rate;
        let net = output - input;
        self.post(month_start(key)?, net)?;
        let paid = self.due.remove(key).unwrap_or(0.0);
        let ar = m.wc.ar * self.sales_rate;
        let ap = m.wc.ap * self.purchases_rate;
        let cash = output - (ar - self.ar_tax) - input + (ap - self.ap_tax) - paid;
        check_gap(
            [
                output,
                -ar,
                self.ar_tax,
                -input,
                ap,
                -self.ap_tax,
                -paid,
                -cash,
            ],
            "GST cash",
        )?;
        self.ar_tax = ar;
        self.ap_tax = ap;
        self.payable_change += net - paid;
        self.cash_change += cash;
        Ok(cash)
    }
}

struct Sheet {
    cash: f64,
    ar: f64,
    inventory: f64,
    fixed: f64,
    ap: f64,
    gst: f64,
    payroll: [f64; 3],
    tax: f64,
    debt: f64,
}

impl Sheet {
    fn assets(&self) -> [f64; 4] {
        [self.cash, self.ar, self.inventory, self.fixed]
    }

    fn liabilities(&self) -> [f64; 7] {
        let [paygw, super_due, other] = self.payroll;
        [
            self.ap, self.gst, paygw, super_due, other, self.tax, self.debt,
        ]
    }

    fn net_assets(&self) -> f64 {
        self.assets().iter().sum::<f64>() - self.liabilities().iter().sum::<f64>()
    }

    fn row(&self, equity: f64) -> Result<Row, String> {
        let assets = self.assets().iter().sum::<f64>();
        let liabilities = self.liabilities().iter().sum::<f64>();
        let difference = assets - liabilities - equity;
        check_gap(self.assets().into_iter().chain([-assets]), "total assets")?;
        check_gap(
            self.liabilities().into_iter().chain([-liabilities]),
            "total liabilities",
        )?;
        check_gap([assets, -liabilities, -equity], "balance sheet")?;
        let [paygw, super_due, other] = self.payroll;
        numbers([
            ("cash", self.cash),
            ("receivables", self.ar),
            ("inventory", self.inventory),
            ("fixed_assets", self.fixed),
            ("payables", self.ap),
            ("gst_payable", self.gst),
            ("paygw_payable", paygw),
            ("super_payable", super_due),
            ("other_payroll_payable", other),
            ("income_tax_payable", self.tax),
            ("debt", self.debt),
            ("total_assets", assets),
            ("total_liabilities", liabilities),
            ("equity", equity),
            ("check_balance", difference),
        ])
    }
}

#[derive(Default)]
struct Changes {
    fixed: f64,
    tax: f64,
    earnings: f64,
    cash_gap: f64,
    equity_gap: f64,
}

/// Build all three statements from a YAML mapping containing `entity` and
/// optionally `gst` and dated `payroll` settlement events. Equity follows
/// net income. A material reconciliation difference stops the forecast.
pub fn three_way_from_config(config: &str) -> Result<ThreeWayForecast, String> {
    let input: Input = parse(config)?;
    let p = Projection::new(input.entity)?;
    let before = month_start(&p.months[0])? - Months::new(1);
    if before.year() < 1 {
        return Err("opening balance sheet needs a month in year 1 or later".into());
    }
    let mut gst = Gst::new(input.gst, &p.cfg, before)?;
    let (pay_opening, payroll) = if input.payroll.is_empty() {
        Default::default()
    } else {
        settle(&input.payroll, &p.months)?
    };
    let opening = &p.cfg.opening_balances;
    let mut sheet = Sheet {
        cash: opening.cash,
        ar: opening.ar * (1.0 + gst.sales_rate),
        inventory: opening.inventory,
        fixed: opening.fixed_assets,
        ap: opening.ap * (1.0 + gst.purchases_rate),
        gst: opening.gst_payable,
        payroll: grouped(pay_opening, true)?,
        tax: opening.income_tax_payable,
        debt: sum(p.cfg.debt.iter().map(|loan| loan.balance)),
    };
    let equity = sheet.net_assets();
    check_gap(
        p.cfg
            .debt
            .iter()
            .map(|loan| loan.balance)
            .chain([-sheet.debt]),
        "opening debt",
    )?;
    let mut result = ThreeWayForecast::default();
    result
        .balance_sheet
        .insert(before.format("%Y-%m").to_string(), sheet.row(equity)?);
    let mut cash = Cash::new(&p.cfg);
    let mut changes = Changes::default();
    p.run(|p, i, m| {
        let key = &p.months[i];
        let opening = &p.cfg.opening_balances;
        let pay = payroll.get(i);
        let mut forecast = cash.row(p, i, &m, pay)?;
        let profit = amount(&forecast, "net_income")?;
        let provision = amount(&forecast, "tax")?;
        let paid = if forecast.contains_key("tax_paid") {
            amount(&forecast, "tax_paid")?
        } else {
            provision
        };
        let tax = provision - paid;
        let da = p.cfg.da_monthly;
        let capex = p.cfg.capex_monthly;
        let gst_cash = gst.advance(key, &m, capex)?;
        let operating = amount(&forecast, "operating_cash_flow")? + gst_cash;
        let closing = amount(&forecast, "ending_cash")? + gst.cash_change;
        let change = operating - capex - m.principal;
        let (cost, wages) = pay.map_or((0.0, 0.0), |p| (p.cost(), p.paid()));
        let unpaid = cost - wages;
        // Paid wages reduce both profit and cash. An unpaid movement of
        // zero cannot tell us whether either statement kept that expense.
        let bad = m.revenue * p.cfg.working_capital.bad_debt_share;
        let trading = [m.revenue, -m.cogs, -m.opex, -bad];
        check_gap(
            [m.revenue, -m.cogs, -amount(&forecast, "gross_profit")?],
            "gross profit",
        )?;
        check_gap(
            trading
                .into_iter()
                .chain([-cost, -amount(&forecast, "ebitda")?]),
            "EBITDA",
        )?;
        let pretax = trading.into_iter().chain([-cost, -da, -m.interest]);
        check_gap(
            pretax.clone().chain([-amount(&forecast, "pretax_income")?]),
            "pretax income",
        )?;
        let profit_gap = check_gap(pretax.chain([-provision, -profit]), "net income")?;
        let operating_gap = check_gap(
            trading.into_iter().chain([
                -m.interest,
                -paid,
                -wages,
                -m.wc.d_ar,
                m.wc.d_ap,
                -m.wc.d_inventory,
                gst_cash,
                -operating,
            ]),
            "cash receipts and payments",
        )?;
        check_gap(
            [profit, da, m.wc.impact(), unpaid, tax, gst_cash, -operating],
            "operating cash flow",
        )?;
        let change_gap = check_gap([operating, -capex, -m.principal, -change], "change in cash")?;
        changes.cash_gap = check_gap(
            [
                sheet.cash,
                change,
                -closing,
                changes.cash_gap,
                operating_gap,
                change_gap,
            ],
            "closing cash",
        )?;
        check_gap([sheet.debt, -m.principal, -m.ending_debt], "debt movement")?;
        changes.fixed += capex - da;
        changes.tax += tax;
        let previous_equity = equity + changes.earnings;
        changes.earnings += profit;
        let current_equity = equity + changes.earnings;
        changes.equity_gap = check_gap(
            [
                previous_equity,
                profit,
                -current_equity,
                changes.equity_gap,
                profit_gap,
            ],
            "equity movement",
        )?;
        let next = Sheet {
            cash: closing,
            ar: m.wc.ar * (1.0 + gst.sales_rate),
            inventory: m.wc.inventory,
            fixed: opening.fixed_assets + changes.fixed,
            ap: m.wc.ap * (1.0 + gst.purchases_rate),
            gst: opening.gst_payable + gst.payable_change,
            payroll: pay
                .map(|p| p.liabilities())
                .transpose()?
                .unwrap_or_default(),
            tax: opening.income_tax_payable + changes.tax,
            debt: m.ending_debt,
        };
        if next.fixed < -FLOW_TOLERANCE {
            return Err("D&A takes fixed assets below nil".into());
        }
        check_gap(
            [sheet.fixed, capex, -da, -next.fixed],
            "fixed asset movement",
        )?;
        check_gap([sheet.tax, tax, -next.tax], "income tax liability")?;
        result
            .balance_sheet
            .insert(key.clone(), next.row(current_equity)?);
        result.cash_flow.insert(
            key.clone(),
            numbers([
                ("net_income", profit),
                ("da", da),
                ("working_capital", m.wc.impact()),
                ("payroll_unpaid", unpaid),
                ("income_tax_unpaid", tax),
                ("gst", gst_cash),
                ("operating_cash_flow", operating),
                ("capex", -capex),
                ("debt_repaid", -m.principal),
                ("change_in_cash", change),
                ("opening_cash", sheet.cash),
                ("closing_cash", closing),
            ])?,
        );
        forecast.retain(|line, _| {
            matches!(
                line.as_str(),
                "revenue"
                    | "cogs"
                    | "gross_profit"
                    | "opex"
                    | "bad_debts"
                    | "payroll"
                    | "ebitda"
                    | "da"
                    | "interest"
                    | "pretax_income"
                    | "tax"
                    | "net_income"
            )
        });
        result.profit_and_loss.insert(key.clone(), forecast);
        sheet = next;
        Ok(())
    })?;
    Ok(result)
}
