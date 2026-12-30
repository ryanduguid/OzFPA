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

struct PolicyParams {
    rate: BigDecimal,
    floor: BigDecimal,
    keep: BigDecimal,
    limit: BigDecimal,
    covenant_floor: Option<f64>,
    auto_draw: bool,
    sweep_surplus: bool,
    has_rate: bool,
}

struct PolicyState {
    cash: BigDecimal,
    drawn: BigDecimal,
    scale: BigDecimal,
}

struct PolicyFlows<'a> {
    receipt: &'a BigDecimal,
    payment: &'a BigDecimal,
    draw: &'a BigDecimal,
    repay: &'a BigDecimal,
}

fn clamp_drawn(
    drawn: BigDecimal,
    cap: &BigDecimal,
    half_cent: &BigDecimal,
    week: usize,
) -> Result<BigDecimal, String> {
    if drawn < -half_cent {
        return Err(format!(
            "facility repayments exceed drawn balance in week {week}"
        ));
    }
    if drawn > cap + half_cent {
        return Err(format!(
            "facility draws exceed facility_limit in week {week}"
        ));
    }
    Ok(drawn.clamp(BigDecimal::zero(), cap.clone()))
}

fn finite_decimals(
    receipts: Vec<f64>,
    payments: Vec<f64>,
) -> Result<(Vec<BigDecimal>, Vec<BigDecimal>), String> {
    for (i, (r, d)) in receipts.iter().zip(&payments).enumerate() {
        if !r.is_finite() || !d.is_finite() {
            return Err(format!("non-finite projection in week {}", i + 1));
        }
    }
    Ok((
        receipts.into_iter().map(decimal).collect(),
        payments.into_iter().map(decimal).collect(),
    ))
}

struct PolicyWeekTotals {
    opening: BigDecimal,
    charge: BigDecimal,
    cap: BigDecimal,
    draw: BigDecimal,
    repay: BigDecimal,
}

impl PolicyParams {
    fn adjust_liquidity(
        &self,
        state: &mut PolicyState,
        cap: &BigDecimal,
        half_cent: &BigDecimal,
    ) -> (BigDecimal, BigDecimal) {
        // Clip first. Exactly half a cent rounds to even (zero).
        let raw_draw = (&self.floor * &state.scale - &state.cash).min(cap - &state.drawn);
        let raw_repay = (&state.cash - &self.keep * &state.scale).min(state.drawn.clone());
        let draw = if self.auto_draw && raw_draw > *half_cent {
            raw_draw
        } else {
            BigDecimal::zero()
        };
        let repay = if self.sweep_surplus && raw_repay > *half_cent {
            raw_repay
        } else {
            BigDecimal::zero()
        };
        let movement = &draw - &repay;
        state.cash += &movement;
        state.drawn += &movement;
        (draw, repay)
    }

    fn week_row(
        &self,
        week: usize,
        flows: PolicyFlows<'_>,
        state: &PolicyState,
        totals: PolicyWeekTotals,
    ) -> Result<Week, String> {
        let auto_draw = reported(&totals.draw, &state.scale);
        let available = totals.cap - &state.drawn;
        let headroom = reported(&(&state.cash + &available), &state.scale);
        let facility_repayments =
            reported(&(flows.repay * &state.scale + &totals.repay), &state.scale);
        Week {
            week,
            receipts: amount(flows.receipt),
            disbursements: amount(flows.payment),
            facility_draws: Some(if flows.draw.is_zero() {
                auto_draw
            } else {
                reported(&(flows.draw * &state.scale + totals.draw), &state.scale)
            }),
            facility_repayments: Some(facility_repayments),
            facility_interest: self
                .has_rate
                .then(|| reported(&totals.charge, &state.scale)),
            auto_draws: Some(auto_draw),
            auto_repayments: Some(reported(&totals.repay, &state.scale)),
            net_cash: reported(&(&state.cash - totals.opening), &state.scale),
            ending_cash: reported(&state.cash, &state.scale),
            drawn_balance: Some(reported(&state.drawn, &state.scale)),
            available_facility: Some(reported(&available, &state.scale)),
            headroom: Some(headroom),
            min_liquidity_breach: self.covenant_floor.map(|f| cent_round(headroom) < f),
        }
        .checked()
    }

    fn step(
        &self,
        week: usize,
        flows: PolicyFlows<'_>,
        state: &mut PolicyState,
    ) -> Result<Week, String> {
        // Carry both balances over a common denominator of 52^week.
        // Dividing earlier would round recurring interest before the next decision.
        let charge = &state.drawn * &self.rate;
        state.scale *= 52;
        let opening = &state.cash * 52;
        let delta = (flows.draw - flows.repay) * &state.scale;
        state.cash = &opening + (flows.receipt - flows.payment) * &state.scale + &delta - &charge;
        state.drawn = &state.drawn * 52 + delta;
        if !reported(&state.cash, &state.scale).is_finite() {
            return Err(format!("non-finite projection in week {week}"));
        }
        let cap = &self.limit * &state.scale;
        let half_cent = BigDecimal::new(5.into(), 3) * &state.scale;
        let raw_drawn = std::mem::replace(&mut state.drawn, BigDecimal::zero());
        state.drawn = clamp_drawn(raw_drawn, &cap, &half_cent, week)?;
        let (draw, repay) = self.adjust_liquidity(state, &cap, &half_cent);
        self.week_row(
            week,
            flows,
            state,
            PolicyWeekTotals {
                opening,
                charge,
                cap,
                draw,
                repay,
            },
        )
    }
}

pub(crate) struct DiscountSchedule {
    weekly: Vec<Week>,
    exact_net: Option<(f64, Vec<BigDecimal>)>,
}

impl DiscountSchedule {
    pub(crate) fn adjusted(&self, cfg: &Config, changes: Vec<f64>) -> Result<Vec<Week>, String> {
        for (row, change) in self.weekly.iter().zip(&changes) {
            if !(row.disbursements + change).is_finite() {
                return Err(format!("non-finite projection in week {}", row.week));
            }
        }
        if let Some((limit, net)) = &self.exact_net {
            return cfg.policy_path(
                *limit,
                cfg.opening_cash,
                net,
                changes.into_iter().map(decimal).collect(),
            );
        }
        let net = self
            .weekly
            .iter()
            .map(|w| w.receipts - w.disbursements)
            .collect();
        cfg.path(cfg.opening_cash, net, changes)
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
            return self.policy_path(limit, balance, &receipts, payments);
        }
        let (receipts, payments) = self.forecast_flows(case, std::convert::identity)?;
        self.path(balance, receipts, payments)
    }

    pub(crate) fn discount_schedule(&self) -> Result<DiscountSchedule, String> {
        let case = Scenario::default();
        if let Some(limit) = self.facility_limit.filter(|_| self.has_liquidity_policy()) {
            // Validate the original schedule, then reuse its exact net for each offer.
            // Reported floats can lose postings or move a half-cent tie.
            let (receipts, payments) = self.forecast_flows(&case, decimal)?;
            let net = receipts.iter().zip(&payments).map(|(r, d)| r - d).collect();
            let weekly = self.policy_path(limit, self.opening_cash, &receipts, payments)?;
            return Ok(DiscountSchedule {
                weekly,
                exact_net: Some((limit, net)),
            });
        }
        Ok(DiscountSchedule {
            weekly: self.project(&case)?,
            exact_net: None,
        })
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
        receipts: &[BigDecimal],
        payments: Vec<BigDecimal>,
    ) -> Result<Vec<Week>, String> {
        let none = std::collections::BTreeMap::new();
        let draws = sum_flows(self, &self.facility_draws, &[], &[], &none, decimal)?;
        let repayments = sum_flows(self, &self.facility_repayments, &[], &[], &none, decimal)?;
        let floor = decimal(self.min_cash.unwrap_or(0.0));
        let params = PolicyParams {
            rate: decimal(self.facility_rate.unwrap_or(0.0)),
            keep: &floor + decimal(self.headroom_buffer),
            floor,
            limit: decimal(limit),
            covenant_floor: self.min_liquidity.map(cent_round),
            auto_draw: self.auto_draw,
            sweep_surplus: self.sweep_surplus,
            has_rate: self.facility_rate.is_some(),
        };
        let mut state = PolicyState {
            cash: decimal(balance),
            drawn: decimal(self.opening_drawn),
            scale: BigDecimal::from(1),
        };
        let mut path = Vec::with_capacity(self.weeks);
        for i in 0..self.weeks {
            let flows = PolicyFlows {
                receipt: &receipts[i],
                payment: &payments[i],
                draw: &draws[i],
                repay: &repayments[i],
            };
            path.push(params.step(i + 1, flows, &mut state)?);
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
                // Action projections supply adjusted weekly totals.
                let (receipts, payments) = finite_decimals(receipts, payments)?;
                return self.policy_path(limit, balance, &receipts, payments);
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
