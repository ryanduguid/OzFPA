//! Working capital movements for the monthly cash model.

use serde::{Deserialize, Serialize};

use crate::entity::{Opening, finite};
use crate::inputs::magnitude;

pub(crate) const FLOW_TOLERANCE: f64 = 1e-6;

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Inventory {
    #[default]
    Days,
    Replenishment,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkingCapital {
    dso_days: Option<f64>,
    dpo_days: f64,
    dio_days: f64,
    collection_profile: Option<Vec<f64>>,
    opening_ar_collection_profile: Option<Vec<f64>>,
    #[serde(default)]
    pub bad_debt_share: f64,
    write_off_after_months: Option<usize>,
    #[serde(default)]
    inventory_basis: Inventory,
}

// Match math.fsum. Keep each addition's exact residual so large opposing
// amounts cannot erase small cash flows before the final rounding.
#[derive(Clone, Default)]
pub(crate) struct PreciseSum(Vec<f64>);

impl PreciseSum {
    pub fn add(&mut self, mut high: f64, label: &str) -> Result<(), String> {
        self.0.retain_mut(|low| {
            if high.abs() < low.abs() {
                std::mem::swap(&mut high, low);
            }
            let next = high + *low;
            *low -= next - high;
            high = next;
            *low != 0.0
        });
        finite(high, label)?;
        if high != 0.0 {
            self.0.push(high);
        }
        Ok(())
    }

    pub fn total(&self) -> f64 {
        let mut parts = self.0.iter().rev();
        let mut total = 0.0;
        while let Some(&part) = parts.next() {
            let next = total + part;
            let tail = part - (next - total);
            total = next;
            if tail != 0.0 {
                // A smaller residual with the same sign breaks an exact halfway tie.
                let step = 2.0 * tail;
                if parts
                    .next()
                    .is_some_and(|x| x.is_sign_positive() == tail.is_sign_positive())
                    && (total + step) - total == step
                {
                    total += step;
                }
                break;
            }
        }
        total
    }

    pub fn abs_below(&self, limit: f64, label: &str) -> Result<bool, String> {
        let rounded = self.total();
        if rounded.abs() != limit {
            return Ok(rounded.abs() < limit);
        }
        // On the boundary, remove the rounded value to recover which side the sum lies on.
        let residual = precise_sum(self.0.iter().copied().chain([-rounded]), label)?;
        Ok(residual * rounded.signum() < 0.0)
    }
}

pub(crate) fn precise_sum(
    values: impl IntoIterator<Item = f64>,
    label: &str,
) -> Result<f64, String> {
    let mut sum = PreciseSum::default();
    for value in values {
        sum.add(value, label)?;
    }
    Ok(sum.total())
}

fn profile(shares: &[f64], expected: f64, slack: f64) -> Result<(), String> {
    if shares.is_empty() {
        return Err("empty collection profile".into());
    }
    for &share in shares {
        magnitude(share, "collection share")?;
    }
    let actual = precise_sum(shares.iter().copied(), "collection share total")?;
    if (actual - expected).abs() > (1e-9 * actual.max(expected)).max(slack) {
        return Err(format!(
            "collection shares must sum to {expected}, got {actual}"
        ));
    }
    Ok(())
}

fn cash_sum(terms: impl IntoIterator<Item = f64>, flow: &str) -> Result<f64, String> {
    // Scale the dozen or fewer terms by a power of two to avoid overflow
    // before large opposing amounts cancel.
    Ok(precise_sum(terms.into_iter().map(|value| value / 16.0), flow)? * 16.0)
}

pub(crate) fn reconcile(terms: impl IntoIterator<Item = f64>, flow: &str) -> Result<f64, String> {
    let gap = cash_sum(terms, flow)?;
    if !gap.is_finite() || gap.abs() > FLOW_TOLERANCE {
        return Err(format!("{flow} mismatch with scheduled cash"));
    }
    Ok(gap)
}

pub(crate) fn check_gap(terms: impl IntoIterator<Item = f64>, label: &str) -> Result<f64, String> {
    let gap = cash_sum(terms, label)?;
    if !gap.is_finite() || gap.abs() > FLOW_TOLERANCE {
        return Err(format!("{label} (difference {gap})"));
    }
    Ok(gap)
}

impl WorkingCapital {
    pub(crate) fn workbook_days(&self) -> Result<[f64; 3], String> {
        if self.collection_profile.is_some() {
            return Err("the Excel export does not support collection_profile; its receivables are days-based".into());
        }
        if !matches!(self.inventory_basis, Inventory::Days) {
            return Err("the Excel export does not support inventory_basis replenishment; its inventory is days-based".into());
        }
        let dso = self.dso_days.ok_or("the Excel export needs dso_days")?;
        Ok([dso, self.dio_days, self.dpo_days])
    }

    pub fn validate(&self, opening_ar: f64) -> Result<(), String> {
        magnitude(self.dpo_days, "dpo_days")?;
        magnitude(self.dio_days, "dio_days")?;
        let loss = self.bad_debt_share;
        if !(0.0..1.0).contains(&loss) || (loss > 0.0) != self.write_off_after_months.is_some() {
            return Err(
                "bad_debt_share must be in [0, 1) and needs a write-off lag exactly when positive"
                    .into(),
            );
        }
        match (self.dso_days, &self.collection_profile) {
            (Some(days), None) => {
                magnitude(days, "dso_days")?;
                if self.opening_ar_collection_profile.is_some() || loss > 0.0 {
                    return Err(
                        "opening collection shares and bad debts need collection_profile".into(),
                    );
                }
            }
            (None, Some(shares)) => {
                profile(shares, 1.0 - loss, loss.next_up() - loss)?;
                if let Some(opening) = &self.opening_ar_collection_profile {
                    profile(opening, 1.0, 0.0)?;
                } else if opening_ar != 0.0 {
                    return Err("opening receivables need opening_ar_collection_profile".into());
                }
            }
            _ => return Err("supply exactly one of dso_days and collection_profile".into()),
        }
        Ok(())
    }
}

pub(crate) struct Balances {
    opening_ar: f64,
    gross_change: f64,
    allowance: f64,
    ar: f64,
    ap: f64,
    stock: f64,
}

pub(crate) struct Collections {
    pub receipts: f64,
    pub bad_debts: f64,
    pub write_offs: f64,
    pub gross_ar: f64,
    pub allowance: f64,
}

pub(crate) struct Movement {
    pub ar: f64,
    pub ap: f64,
    pub inventory: f64,
    pub d_ar: f64,
    pub d_ap: f64,
    pub d_inventory: f64,
    pub purchases: Option<f64>,
    pub collections: Option<Collections>,
    pub scheduled: Option<[f64; 4]>,
}

impl Movement {
    pub fn impact(&self) -> f64 {
        -self.d_ar + self.d_ap - self.d_inventory
    }
}

impl Balances {
    pub fn new(opening: &Opening) -> Self {
        Self {
            opening_ar: opening.ar,
            gross_change: 0.0,
            allowance: 0.0,
            ar: opening.ar,
            ap: opening.ap,
            stock: opening.inventory,
        }
    }

    fn receivables(&mut self, wc: &WorkingCapital, sales: &[f64]) -> (f64, Option<Collections>) {
        let month = sales.len() - 1;
        if let Some(days) = wc.dso_days {
            return (sales[month] * (days / 30.0), None);
        }
        let shares = wc
            .collection_profile
            .as_ref()
            .expect("validated collection basis");
        let mut cash = 0.0;
        for (share, amount) in shares.iter().zip(sales.iter().rev()) {
            cash += share * amount;
        }
        if let Some(share) = wc
            .opening_ar_collection_profile
            .as_ref()
            .and_then(|s| s.get(month))
        {
            cash += share * self.opening_ar;
        }
        let write_off = wc
            .write_off_after_months
            .and_then(|lag| month.checked_sub(lag))
            .map_or(0.0, |i| sales[i] * wc.bad_debt_share);
        self.gross_change += sales[month] - cash - write_off;
        let bad_debts = sales[month] * wc.bad_debt_share;
        self.allowance += bad_debts - write_off;
        let gross_ar = self.opening_ar + self.gross_change;
        let collections = Collections {
            receipts: cash,
            bad_debts,
            write_offs: write_off,
            gross_ar,
            allowance: self.allowance,
        };
        (gross_ar - self.allowance, Some(collections))
    }

    fn advance_inventory(
        &self,
        wc: &WorkingCapital,
        cost: f64,
    ) -> Result<(f64, Option<f64>), String> {
        let target = cost * (wc.dio_days / 30.0);
        match wc.inventory_basis {
            Inventory::Days => Ok((target, None)),
            Inventory::Replenishment => {
                let bought = (target - self.stock + cost).max(0.0);
                let gap = cash_sum([target, -self.stock, cost, -bought], "purchases")?;
                let closing = self.stock + bought - cost;
                for delta in [gap, target - closing] {
                    if delta > FLOW_TOLERANCE || (bought > 0.0 && delta < -FLOW_TOLERANCE) {
                        return Err("purchases miss the inventory target".into());
                    }
                }
                Ok((closing, Some(bought)))
            }
        }
    }

    pub fn advance(
        &mut self,
        wc: &WorkingCapital,
        sales: &[f64],
        cost: f64,
    ) -> Result<Movement, String> {
        let (ar, collections) = self.receivables(wc, sales);
        let scheduled = collections.as_ref().map(|c| c.receipts);
        let ap = cost * (wc.dpo_days / 30.0);
        let (stock, replenishment) = self.advance_inventory(wc, cost)?;
        let (da, dp, di) = (ar - self.ar, ap - self.ap, stock - self.stock);
        let revenue = sales[sales.len() - 1];
        let mut receipts = revenue - da;
        if let Some(cash) = scheduled {
            let gap = reconcile(
                [revenue, -revenue * wc.bad_debt_share, -da, -cash],
                "customer receipts",
            )?;
            receipts = cash.min(cash + gap);
        }
        let purchases = cost + di;
        // Stock movements can lose a small purchase against a large opening balance.
        let ([purchase, stock_change], payments) = if let Some(bought) = replenishment {
            reconcile([cost, di, -bought], "purchases")?;
            ([-bought, 0.0], (purchases - dp).min(bought - dp))
        } else {
            ([-cost, -di], purchases - dp)
        };
        check_non_negative_flows(receipts, purchases, payments)?;
        (self.ar, self.ap, self.stock) = (ar, ap, stock);
        Ok(Movement {
            ar,
            ap,
            inventory: stock,
            d_ar: da,
            d_ap: dp,
            d_inventory: di,
            purchases: replenishment,
            collections,
            scheduled: scheduled.map(|cash| [cash, purchase, stock_change, dp]),
        })
    }
}

fn check_non_negative_flows(receipts: f64, purchases: f64, payments: f64) -> Result<(), String> {
    for (label, value) in [
        ("customer receipts", receipts),
        ("purchases", purchases),
        ("supplier payments", payments),
    ] {
        finite(value, label)?;
        if value < -FLOW_TOLERANCE {
            return Err(format!(
                "working capital implies negative {label} of {value}"
            ));
        }
    }
    Ok(())
}
