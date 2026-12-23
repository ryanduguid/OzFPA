//! Profit and loss, cash flow and an independently rolled balance sheet.

use std::collections::BTreeMap;

use jiff::{ToSpan, civil::Date};
use serde::{Deserialize, Serialize};

use crate::MonthlyTable;
use crate::capital::{FLOW_TOLERANCE, check_gap};
use crate::entity::Entity;
use crate::gst::{Assumptions, Calendar};
use crate::inputs::{non_null, parse};
use crate::model::{Cash, amount, profit_and_loss};
use crate::monthly::month_start;
use crate::schedules::{EntityConfig, Month, Projection, Row, numbers};
use crate::score::sum;
use crate::settlement::{Payroll, PayrollEvent, grouped, settle};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    entity: Entity,
    gst: Option<Assumptions>,
    #[serde(default, deserialize_with = "non_null")]
    payroll: Vec<PayrollEvent>,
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
    fn new(input: Option<Assumptions>, cfg: &Entity, before: Date) -> Result<Self, String> {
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

    fn post(&mut self, month: Date, amount: f64) -> Result<(), String> {
        if let Some(payment) = self.calendar.as_mut().unwrap().post(month, amount)? {
            // A delayed December return and January's return can fall together.
            let key = format!(
                "{:04}-{:02}",
                payment.due_date.year(),
                payment.due_date.month()
            )
            .to_string();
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
        let gst = calendar.accrue(m.revenue, purchases + m.opex + capex)?;
        self.post(month_start(key)?, gst.net_gst)?;
        let paid = self.due.remove(key).unwrap_or(0.0);
        let ar = m.wc.ar * self.sales_rate;
        let ap = m.wc.ap * self.purchases_rate;
        let cash = gst.output_gst - (ar - self.ar_tax) - gst.input_gst + (ap - self.ap_tax) - paid;
        check_gap(
            [
                gst.output_gst,
                -ar,
                self.ar_tax,
                -gst.input_gst,
                ap,
                -self.ap_tax,
                -paid,
                -cash,
            ],
            "GST cash",
        )?;
        self.ar_tax = ar;
        self.ap_tax = ap;
        self.payable_change += gst.net_gst - paid;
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

    fn opening(cfg: &Entity, gst: &Gst, payroll: [f64; 3]) -> Result<Self, String> {
        let opening = &cfg.opening_balances;
        let sheet = Sheet {
            cash: opening.cash,
            ar: opening.ar * (1.0 + gst.sales_rate),
            inventory: opening.inventory,
            fixed: opening.fixed_assets,
            ap: opening.ap * (1.0 + gst.purchases_rate),
            gst: opening.gst_payable,
            payroll,
            tax: opening.income_tax_payable,
            debt: sum(cfg.debt.iter().map(|loan| loan.balance)),
        };
        check_gap(
            cfg.debt
                .iter()
                .map(|loan| loan.balance)
                .chain([-sheet.debt]),
            "opening debt",
        )?;

        Ok(sheet)
    }

    fn close(&self, end: &MonthEnd, gst: &Gst, changes: &Changes) -> Result<Self, String> {
        let m = end.month;
        let opening = &end.cfg.opening_balances;
        let next = Self {
            cash: end.closing,
            ar: m.wc.ar * (1.0 + gst.sales_rate),
            inventory: m.wc.inventory,
            fixed: opening.fixed_assets + changes.fixed,
            ap: m.wc.ap * (1.0 + gst.purchases_rate),
            gst: opening.gst_payable + gst.payable_change,
            payroll: end
                .pay
                .map(Payroll::liabilities)
                .transpose()?
                .unwrap_or_default(),
            tax: opening.income_tax_payable + changes.tax,
            debt: m.ending_debt,
        };
        if next.fixed < -FLOW_TOLERANCE {
            return Err("D&A takes fixed assets below nil".into());
        }
        check_gap(
            [
                self.fixed,
                end.cfg.capex_monthly,
                -end.cfg.da_monthly,
                -next.fixed,
            ],
            "fixed asset movement",
        )?;
        check_gap(
            [self.tax, end.unpaid_tax(), -next.tax],
            "income tax liability",
        )?;
        Ok(next)
    }
}

/// The independent profit, cash and balance checks use the same monthly inputs.
struct MonthEnd<'a> {
    cfg: &'a Entity,
    month: &'a Month,
    pay: Option<&'a Payroll>,
    profit: f64,
    provision: f64,
    paid: f64,
    cost: f64,
    wages: f64,
    gst_cash: f64,
    operating: f64,
    closing: f64,
}

impl<'a> MonthEnd<'a> {
    fn new(
        cfg: &'a Entity,
        month: &'a Month,
        pay: Option<&'a Payroll>,
        forecast: &Row,
        gst: &mut Gst,
        key: &str,
    ) -> Result<Self, String> {
        let profit = amount(forecast, "net_income")?;
        let provision = amount(forecast, "tax")?;
        let paid = if forecast.contains_key("tax_paid") {
            amount(forecast, "tax_paid")?
        } else {
            provision
        };
        let gst_cash = gst.advance(key, month, cfg.capex_monthly)?;
        let operating = amount(forecast, "operating_cash_flow")? + gst_cash;
        let closing = amount(forecast, "ending_cash")? + gst.cash_change;
        let (cost, wages) = pay.map_or((0.0, 0.0), |p| (p.cost(), p.paid()));
        Ok(Self {
            cfg,
            month,
            pay,
            profit,
            provision,
            paid,
            cost,
            wages,
            gst_cash,
            operating,
            closing,
        })
    }

    fn unpaid_tax(&self) -> f64 {
        self.provision - self.paid
    }

    fn change(&self) -> f64 {
        self.operating - self.cfg.capex_monthly - self.month.principal
    }

    fn trading(&self) -> [f64; 4] {
        let m = self.month;
        let bad = m.revenue * self.cfg.working_capital.bad_debt_share;
        [m.revenue, -m.cogs, -m.opex, -bad]
    }

    fn profit_gap(&self, forecast: &Row) -> Result<f64, String> {
        let m = self.month;
        // Check the expense and payment separately even when unpaid wages are zero.
        let trading = self.trading();
        check_gap(
            [m.revenue, -m.cogs, -amount(forecast, "gross_profit")?],
            "gross profit",
        )?;
        check_gap(
            trading
                .into_iter()
                .chain([-self.cost, -amount(forecast, "ebitda")?]),
            "EBITDA",
        )?;
        let pretax = trading
            .into_iter()
            .chain([-self.cost, -self.cfg.da_monthly, -m.interest]);
        check_gap(
            pretax.clone().chain([-amount(forecast, "pretax_income")?]),
            "pretax income",
        )?;
        check_gap(pretax.chain([-self.provision, -self.profit]), "net income")
    }

    fn operating_gap(&self) -> Result<f64, String> {
        let m = self.month;
        let gap = check_gap(
            self.trading().into_iter().chain([
                -m.interest,
                -self.paid,
                -self.wages,
                -m.wc.d_ar,
                m.wc.d_ap,
                -m.wc.d_inventory,
                self.gst_cash,
                -self.operating,
            ]),
            "cash receipts and payments",
        )?;
        check_gap(
            [
                self.profit,
                self.cfg.da_monthly,
                m.wc.impact(),
                self.cost - self.wages,
                self.unpaid_tax(),
                self.gst_cash,
                -self.operating,
            ],
            "operating cash flow",
        )?;
        Ok(gap)
    }

    fn cash_row(&self, opening: f64) -> Result<Row, String> {
        numbers([
            ("net_income", self.profit),
            ("da", self.cfg.da_monthly),
            ("working_capital", self.month.wc.impact()),
            ("payroll_unpaid", self.cost - self.wages),
            ("income_tax_unpaid", self.unpaid_tax()),
            ("gst", self.gst_cash),
            ("operating_cash_flow", self.operating),
            ("capex", -self.cfg.capex_monthly),
            ("debt_repaid", -self.month.principal),
            ("change_in_cash", self.change()),
            ("opening_cash", opening),
            ("closing_cash", self.closing),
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

impl Changes {
    fn advance(
        &mut self,
        sheet: &Sheet,
        end: &MonthEnd,
        equity: f64,
        forecast: &Row,
    ) -> Result<f64, String> {
        let profit_gap = end.profit_gap(forecast)?;
        let operating_gap = end.operating_gap()?;
        let change = end.change();
        let capex = end.cfg.capex_monthly;
        let m = end.month;
        let change_gap = check_gap(
            [end.operating, -capex, -m.principal, -change],
            "change in cash",
        )?;
        self.cash_gap = check_gap(
            [
                sheet.cash,
                change,
                -end.closing,
                self.cash_gap,
                operating_gap,
                change_gap,
            ],
            "closing cash",
        )?;
        check_gap([sheet.debt, -m.principal, -m.ending_debt], "debt movement")?;
        self.fixed += capex - end.cfg.da_monthly;
        self.tax += end.unpaid_tax();
        let previous_equity = equity + self.earnings;
        self.earnings += end.profit;
        let current_equity = equity + self.earnings;
        self.equity_gap = check_gap(
            [
                previous_equity,
                end.profit,
                -current_equity,
                self.equity_gap,
                profit_gap,
            ],
            "equity movement",
        )?;
        Ok(current_equity)
    }
}

/// Build all three statements from a YAML mapping containing `entity` and
/// optionally `gst` and dated `payroll` settlement events. Equity follows
/// net income. A material reconciliation difference stops the forecast.
pub fn three_way_from_config(config: &str) -> Result<ThreeWayForecast, String> {
    let input: Input = parse(config)?;
    let config = EntityConfig::new(input.entity)?;
    let p = config.projection();
    let before = month_start(&p.months[0])? - (1).months();
    if before.year() < 1 {
        return Err("opening balance sheet needs a month in year 1 or later".into());
    }
    let gst = Gst::new(input.gst, p.cfg, before)?;
    let (pay_opening, payroll) = if input.payroll.is_empty() {
        Default::default()
    } else {
        settle(&input.payroll, p.months)?
    };

    let sheet = Sheet::opening(p.cfg, &gst, grouped(pay_opening, true)?)?;
    project_statements(p, before, sheet, gst, &payroll)
}

fn project_statements(
    p: Projection,
    before: Date,
    mut sheet: Sheet,
    mut gst: Gst,
    payroll: &[Payroll],
) -> Result<ThreeWayForecast, String> {
    let equity = sheet.net_assets();
    let mut result = ThreeWayForecast::default();
    result.balance_sheet.insert(
        format!("{:04}-{:02}", before.year(), before.month()),
        sheet.row(equity)?,
    );
    let mut cash = Cash::new(p.cfg);
    let mut changes = Changes::default();
    p.run(|p, i, m| {
        let key = &p.months[i];
        let pay = payroll.get(i);
        let forecast = cash.row(p, i, &m, pay)?;

        let end = MonthEnd::new(p.cfg, &m, pay, &forecast, &mut gst, key)?;
        let current_equity = changes.advance(&sheet, &end, equity, &forecast)?;
        let next = sheet.close(&end, &gst, &changes)?;
        result
            .balance_sheet
            .insert(key.clone(), next.row(current_equity)?);
        result
            .cash_flow
            .insert(key.clone(), end.cash_row(sheet.cash)?);
        result
            .profit_and_loss
            .insert(key.clone(), profit_and_loss(forecast));
        sheet = next;
        Ok(())
    })?;
    Ok(result)
}
