//! Weekly cash, credit and liquidity projections with or without a facility.

use bigdecimal::{BigDecimal, Zero};

use crate::{
    Config, Facility, LiquidityCovenant, Summary, Week, cent_round, inputs::Scenario,
    next_drawn_capped, python_text::float_text, weekly::totals,
};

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
    // Compare at 52 times the weekly amount before adding interest to a large
    // balance. A positive request draws, a negative one sweeps. Ties stay put.
    fn interest_request(&self, principal: f64, interest: f64, cash: [f64; 5]) -> f64 {
        let decimal = |x| {
            float_text(x)
                .parse::<BigDecimal>()
                .expect("finite decimal amount")
        };
        let margin = cash.into_iter().map(decimal).sum::<BigDecimal>()
            - decimal(self.min_cash.unwrap_or(0.0));
        let weeks = BigDecimal::from(52);
        let half_cent = BigDecimal::new(26.into(), 2);
        let mut needed =
            decimal(principal) * decimal(self.facility_rate.unwrap_or(0.0)) - &weeks * &margin;
        if needed <= half_cent {
            needed += &weeks * decimal(self.headroom_buffer);
            if needed >= -half_cent {
                return 0.0;
            }
        } else if margin.is_zero() {
            return interest;
        }
        (needed / weeks)
            .to_string()
            .parse()
            .expect("decimal movement")
    }

    pub(crate) fn apply_policy(
        &self,
        balance: f64,
        drawn: f64,
        limit: f64,
    ) -> (f64, f64, f64, f64) {
        let floor = self.min_cash.unwrap_or(0.0);
        let request = if balance < floor {
            floor - balance
        } else {
            (floor + self.headroom_buffer - balance).min(0.0)
        };
        let request = if (request * 100.0).round_ties_even() == 0.0 {
            0.0
        } else {
            request
        };
        self.settle_policy(balance, drawn, limit, request)
    }

    fn settle_policy(
        &self,
        mut balance: f64,
        mut drawn: f64,
        limit: f64,
        request: f64,
    ) -> (f64, f64, f64, f64) {
        let (mut auto_draw, mut auto_repay) = (0.0, 0.0);
        if !balance.is_finite() || !drawn.is_finite() {
            return (balance, drawn, auto_draw, auto_repay);
        }
        if self.auto_draw && request > 0.0 {
            let available = (limit - drawn).max(0.0);
            if (available * 100.0).round_ties_even() > 0.0 {
                auto_draw = request.min(available);
                balance += auto_draw;
                drawn += auto_draw;
            }
        }
        if self.sweep_surplus && request < 0.0 && (drawn * 100.0).round_ties_even() > 0.0 {
            auto_repay = (-request).min(drawn);
            balance -= auto_repay;
            drawn = (drawn - auto_repay).max(0.0);
        }
        (balance, drawn, auto_draw, auto_repay)
    }

    pub(crate) fn project(&self, case: &Scenario) -> Result<Vec<Week>, String> {
        let receipts = totals(
            self,
            &self.receipts,
            &case.receipts,
            &case.add_receipts,
            &case.extra_receipts,
        )?;
        let payments = totals(
            self,
            &self.disbursements,
            &case.disbursements,
            &case.add_disbursements,
            &case.extra_payments,
        )?;
        self.path(
            case.opening_cash.unwrap_or(self.opening_cash),
            receipts,
            payments,
        )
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
        let show_auto = self.has_liquidity_policy();
        let rate = self.facility_rate.unwrap_or(0.0);
        let interest_policy = show_auto && rate > 0.0;
        let covenant_floor = self.min_liquidity.map(cent_round);
        let mut drawn = self.opening_drawn;
        let mut path = Vec::with_capacity(self.weeks);
        for i in 0..self.weeks {
            let (r, d, draw, repay) = (receipts[i], payments[i], draws[i], repayments[i]);
            let (opening, principal) = (balance, drawn);
            let interest = drawn * rate / 52.0 + 0.0;
            let delta = draw - repay;
            balance += (r - d - interest) + delta;
            if !balance.is_finite() {
                return Err(format!("non-finite projection in week {}", i + 1));
            }
            drawn = next_drawn_capped(drawn + delta, limit, i + 1)?;
            let (auto_d, auto_r);
            (balance, drawn, auto_d, auto_r) = if interest_policy {
                let request =
                    self.interest_request(principal, interest, [opening, r, -d, draw, -repay]);
                self.settle_policy(balance, drawn, limit, request)
            } else {
                self.apply_policy(balance, drawn, limit)
            };
            let (week_draw, week_repay) = (draw + auto_d, repay + auto_r);
            let net_cash = (r - d - interest) + (week_draw - week_repay);
            if interest_policy {
                balance = opening + net_cash;
            }
            let available = limit - drawn;
            let headroom = balance + available;
            let row = Week {
                week: i + 1,
                receipts: r,
                disbursements: d,
                facility_draws: Some(week_draw),
                facility_repayments: Some(week_repay),
                facility_interest: self.facility_rate.map(|_| interest),
                auto_draws: show_auto.then_some(auto_d),
                auto_repayments: show_auto.then_some(auto_r),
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
        if let Some(limit) = self.facility_limit.filter(|_| {
            self.has_debt() || self.has_liquidity_policy() || self.facility_rate.is_some()
        }) {
            return self.debt_path(limit, balance, receipts, payments);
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
