//! Weekly cash, credit and liquidity projections with or without a facility.

use std::ops::AddAssign;

use bigdecimal::{BigDecimal, Zero};

use crate::inputs::Scenario;
use crate::python_text::float_text;
use crate::weekly::{sum_flows, totals};
use crate::{Config, Facility, LiquidityCovenant, Summary, Week, cent_round, next_drawn_capped};

fn decimal(value: f64) -> BigDecimal {
    float_text(value).parse().expect("finite decimal amount")
}

fn amount(value: &BigDecimal) -> f64 {
    value.to_string().parse().expect("decimal amount")
}

fn reported(value: &BigDecimal, scale: &BigDecimal) -> f64 {
    amount(&(value / scale))
}

impl Week {
    fn checked(self) -> Result<Self, String> {
        let amounts = [
            Some(self.receipts),
            Some(self.disbursements),
            self.facility_draws,
            self.facility_repayments,
            self.facility_interest,
            self.auto_draws,
            self.auto_repayments,
            Some(self.net_cash),
            Some(self.ending_cash),
            self.drawn_balance,
            self.available_facility,
            self.headroom,
        ];
        if amounts.into_iter().flatten().all(f64::is_finite) {
            Ok(self)
        } else {
            Err(format!("non-finite projection in week {}", self.week))
        }
    }
}

impl Config {
    pub(crate) fn apply_policy(
        &self,
        mut balance: f64,
        mut drawn: f64,
        limit: f64,
    ) -> (f64, f64, f64, f64) {
        let (mut auto_draw, mut auto_repay) = (0.0, 0.0);
        if !balance.is_finite() || !drawn.is_finite() {
            return (balance, drawn, auto_draw, auto_repay);
        }
        if self.auto_draw
            && let Some(floor) = self.min_cash
        {
            let deficit = floor - balance;
            let available = (limit - drawn).max(0.0);
            if deficit > 0.0
                && (deficit * 100.0).round_ties_even() > 0.0
                && (available * 100.0).round_ties_even() > 0.0
            {
                auto_draw = deficit.min(available);
                balance += auto_draw;
                drawn += auto_draw;
            }
        }
        if self.sweep_surplus {
            let keep = self.min_cash.unwrap_or(0.0) + self.headroom_buffer;
            let surplus = balance - keep;
            if surplus > 0.0
                && (surplus * 100.0).round_ties_even() > 0.0
                && (drawn * 100.0).round_ties_even() > 0.0
            {
                auto_repay = surplus.min(drawn);
                balance -= auto_repay;
                drawn = (drawn - auto_repay).max(0.0);
            }
        }
        (balance, drawn, auto_draw, auto_repay)
    }

    pub(crate) fn project(&self, case: &Scenario) -> Result<Vec<Week>, String> {
        let balance = case.opening_cash.unwrap_or(self.opening_cash);
        if let Some(limit) = self.facility_limit.filter(|_| self.has_liquidity_policy()) {
            let (receipts, payments) = self.forecast_flows(case, decimal)?;
            return self.policy_path(limit, balance, receipts, payments);
        }
        let (receipts, payments) = self.forecast_flows(case, std::convert::identity)?;
        self.path(balance, receipts, payments)
    }

    fn forecast_flows<T: AddAssign + Clone + Default>(
        &self,
        case: &Scenario,
        convert: fn(f64) -> T,
    ) -> Result<(Vec<T>, Vec<T>), String> {
        let receipts = sum_flows(
            self,
            &self.receipts,
            &case.receipts,
            &case.add_receipts,
            &case.extra_receipts,
            convert,
        )?;
        let payments = sum_flows(
            self,
            &self.disbursements,
            &case.disbursements,
            &case.add_disbursements,
            &case.extra_payments,
            convert,
        )?;
        Ok((receipts, payments))
    }

    fn policy_path(
        &self,
        limit: f64,
        balance: f64,
        receipts: Vec<BigDecimal>,
        payments: Vec<BigDecimal>,
    ) -> Result<Vec<Week>, String> {
        let none = std::collections::BTreeMap::new();
        let draws = sum_flows(self, &self.facility_draws, &[], &[], &none, decimal)?;
        let repayments = sum_flows(self, &self.facility_repayments, &[], &[], &none, decimal)?;
        let rate = decimal(self.facility_rate.unwrap_or(0.0));
        let floor = decimal(self.min_cash.unwrap_or(0.0));
        let keep = &floor + decimal(self.headroom_buffer);
        let limit = decimal(limit);
        let covenant_floor = self.min_liquidity.map(cent_round);
        let mut cash = decimal(balance);
        let mut drawn = decimal(self.opening_drawn);
        let mut scale = BigDecimal::from(1);
        let mut path = Vec::with_capacity(self.weeks);
        for i in 0..self.weeks {
            let week = i + 1;
            // Carry both balances over a common denominator of 52^week.
            // Dividing earlier would round recurring interest before the next decision.
            let charge = &drawn * &rate;
            let interest =
                reported(&drawn, &scale) * self.facility_rate.unwrap_or(0.0) / 52.0 + 0.0;
            scale *= 52;
            let opening = &cash * 52;
            let delta = (&draws[i] - &repayments[i]) * &scale;
            cash = &opening + (&receipts[i] - &payments[i]) * &scale + &delta - &charge;
            drawn = drawn * 52 + delta;
            if !reported(&cash, &scale).is_finite() {
                return Err(format!("non-finite projection in week {week}"));
            }

            let cap = &limit * &scale;
            let half_cent = BigDecimal::new(5.into(), 3) * &scale;
            if drawn < -&half_cent {
                return Err(format!(
                    "facility repayments exceed drawn balance in week {week}"
                ));
            }
            if drawn > &cap + &half_cent {
                return Err(format!(
                    "facility draws exceed facility_limit in week {week}"
                ));
            }
            drawn = drawn.clamp(BigDecimal::zero(), cap.clone());

            // Clip first. Exactly half a cent rounds to even (zero).
            let mut draw = (&floor * &scale - &cash).min(&cap - &drawn);
            let mut repay = (&cash - &keep * &scale).min(drawn.clone());
            if !self.auto_draw || draw <= half_cent {
                draw = BigDecimal::zero();
            }
            if !self.sweep_surplus || repay <= half_cent {
                repay = BigDecimal::zero();
            }
            let movement = &draw - &repay;
            cash += &movement;
            drawn += &movement;

            // Preserve the floating-point interest when it covers the entire
            // draw or deficit. Reported values never enter the next calculation.
            let auto_draw = if draw == charge {
                interest
            } else {
                reported(&draw, &scale)
            };
            let available = cap - &drawn;
            let headroom = reported(&(&cash + &available), &scale);
            let row = Week {
                week,
                receipts: amount(&receipts[i]),
                disbursements: amount(&payments[i]),
                facility_draws: Some(if draws[i].is_zero() {
                    auto_draw
                } else {
                    reported(&(&draws[i] * &scale + draw), &scale)
                }),
                facility_repayments: Some(reported(&(&repayments[i] * &scale + &repay), &scale)),
                facility_interest: self.facility_rate.map(|_| interest),
                auto_draws: Some(auto_draw),
                auto_repayments: Some(reported(&repay, &scale)),
                net_cash: reported(&(&cash - opening), &scale),
                ending_cash: if cash == -charge {
                    0.0 - interest
                } else {
                    reported(&cash, &scale)
                },
                drawn_balance: Some(reported(&drawn, &scale)),
                available_facility: Some(reported(&available, &scale)),
                headroom: Some(headroom),
                min_liquidity_breach: covenant_floor.map(|floor| cent_round(headroom) < floor),
            };
            path.push(row.checked()?);
        }
        Ok(path)
    }

    fn debt_path(
        &self,
        limit: f64,
        mut balance: f64,
        receipts: Vec<f64>,
        payments: Vec<f64>,
    ) -> Result<Vec<Week>, String> {
        let none = std::collections::BTreeMap::new();
        let draws = totals(self, &self.facility_draws, &[], &[], &none)?;
        let repayments = totals(self, &self.facility_repayments, &[], &[], &none)?;
        let rate = self.facility_rate.unwrap_or(0.0);
        let covenant_floor = self.min_liquidity.map(cent_round);
        let mut drawn = self.opening_drawn;
        let mut path = Vec::with_capacity(self.weeks);
        for i in 0..self.weeks {
            let (r, d, draw, repay) = (receipts[i], payments[i], draws[i], repayments[i]);
            let interest = drawn * rate / 52.0 + 0.0;
            let delta = draw - repay;
            balance += (r - d - interest) + delta;
            if !balance.is_finite() {
                return Err(format!("non-finite projection in week {}", i + 1));
            }
            drawn = next_drawn_capped(drawn + delta, limit, i + 1)?;
            let net_cash = (r - d - interest) + delta;
            let available = limit - drawn;
            let headroom = balance + available;
            let row = Week {
                week: i + 1,
                receipts: r,
                disbursements: d,
                facility_draws: Some(draw),
                facility_repayments: Some(repay),
                facility_interest: self.facility_rate.map(|_| interest),
                auto_draws: None,
                auto_repayments: None,
                net_cash,
                ending_cash: balance,
                drawn_balance: Some(drawn),
                available_facility: Some(available),
                headroom: Some(headroom),
                min_liquidity_breach: covenant_floor.map(|floor| cent_round(headroom) < floor),
            };
            path.push(row.checked()?);
        }
        Ok(path)
    }

    pub(crate) fn path(
        &self,
        mut balance: f64,
        receipts: Vec<f64>,
        payments: Vec<f64>,
    ) -> Result<Vec<Week>, String> {
        if let Some(limit) = self.facility_limit {
            if self.has_liquidity_policy() {
                // Discount and action projections supply adjusted weekly totals.
                for (i, (r, d)) in receipts.iter().zip(&payments).enumerate() {
                    if !r.is_finite() || !d.is_finite() {
                        return Err(format!("non-finite projection in week {}", i + 1));
                    }
                }
                return self.policy_path(
                    limit,
                    balance,
                    receipts.into_iter().map(decimal).collect(),
                    payments.into_iter().map(decimal).collect(),
                );
            }
            if self.has_debt() || self.facility_rate.is_some() {
                return self.debt_path(limit, balance, receipts, payments);
            }
        }
        let covenant_floor = self.min_liquidity.map(cent_round);
        let mut path = Vec::with_capacity(self.weeks);
        for (i, (receipts, disbursements)) in receipts.into_iter().zip(payments).enumerate() {
            // Keep the Python order of operations, including the separate net.
            let net_cash = receipts - disbursements;
            balance += net_cash;
            let headroom = self.facility_limit.map(|limit| balance + limit);
            let liquidity = headroom.unwrap_or(balance);
            let row = Week {
                week: i + 1,
                receipts,
                disbursements,
                facility_draws: None,
                facility_repayments: None,
                facility_interest: None,
                auto_draws: None,
                auto_repayments: None,
                net_cash,
                ending_cash: balance,
                drawn_balance: None,
                available_facility: None,
                headroom,
                min_liquidity_breach: covenant_floor.map(|floor| cent_round(liquidity) < floor),
            };
            path.push(row.checked()?);
        }
        Ok(path)
    }

    pub(crate) fn summary(&self, scenario: &str, path: &[Week]) -> Summary {
        let mut low = &path[0];
        let mut min_headroom: Option<f64> = None;
        let mut negative_weeks = Vec::new();
        let mut breaches = Vec::new();
        let mut covenant_breaches = Vec::new();
        // Like pandas `round(2)`, compare to the cent with ties to even; keep the raw lowest week.
        let buffer = cent_round(self.headroom_buffer);
        let covenant_floor = self.min_liquidity.map(cent_round);
        for row in path {
            if row.ending_cash < low.ending_cash {
                low = row;
            }
            if let Some(headroom) = row.headroom {
                min_headroom = Some(min_headroom.map_or(headroom, |cur| cur.min(headroom)));
                if cent_round(headroom) < buffer {
                    breaches.push(row.week);
                }
            }
            if let Some(floor) = covenant_floor
                && cent_round(row.headroom.unwrap_or(row.ending_cash)) < floor
            {
                covenant_breaches.push(row.week);
            }
            if cent_round(row.ending_cash) < 0.0 {
                negative_weeks.push(row.week);
            }
        }
        Summary {
            scenario: scenario.into(),
            min_cash: low.ending_cash,
            min_week: low.week,
            first_negative_week: negative_weeks.first().copied(),
            negative_weeks,
            facility: min_headroom.map(|min_headroom| Facility {
                min_headroom,
                first_headroom_breach_week: breaches.first().copied(),
                headroom_breach_weeks: breaches,
            }),
            liquidity_covenant: self.min_liquidity.map(|_| LiquidityCovenant {
                first_min_liquidity_breach_week: covenant_breaches.first().copied(),
                min_liquidity_breach_weeks: covenant_breaches,
            }),
            ending_cash: path[self.weeks - 1].ending_cash,
        }
    }
}
