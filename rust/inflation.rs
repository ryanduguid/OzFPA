// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! CPI, WPI, AWOTE and real-vs-nominal inflation helpers for Australian FP&A.

use indexmap::IndexMap;
use num_bigint::{BigInt, BigUint, Sign};
use serde::{Serialize, Serializer};

use crate::python_text::decimal_digit;

fn finite(value: f64, name: &str) -> Result<f64, String> {
    if !value.is_finite() {
        return Err(format!("{name} must be finite"));
    }
    Ok(value)
}

fn positive(value: f64, name: &str) -> Result<f64, String> {
    let checked = finite(value, name)?;
    if checked <= 0.0 {
        return Err(format!("{name} must be greater than zero"));
    }
    Ok(checked)
}

fn finite_result(value: f64, name: &str) -> Result<f64, String> {
    if !value.is_finite() {
        return Err(format!("{name} overflows finite floating-point range"));
    }
    Ok(value)
}

/// Exact Fisher equation: `(1 + nominal_rate) / (1 + inflation_rate) - 1`.
pub fn real_rate(nominal_rate: f64, inflation_rate: f64) -> Result<f64, String> {
    let nom = finite(nominal_rate, "nominal_rate")?;
    let inf = finite(inflation_rate, "inflation_rate")?;
    if nom <= -1.0 || inf <= -1.0 {
        return Err("rates must be greater than -1".into());
    }
    finite_result((1.0 + nom) / (1.0 + inf) - 1.0, "real_rate")
}

/// Exact Fisher equation: `(1 + real) * (1 + inflation_rate) - 1`.
pub fn nominal_rate(real: f64, inflation_rate: f64) -> Result<f64, String> {
    let r = finite(real, "real")?;
    let inf = finite(inflation_rate, "inflation_rate")?;
    if r <= -1.0 || inf <= -1.0 {
        return Err("rates must be greater than -1".into());
    }
    finite_result((1.0 + r) * (1.0 + inf) - 1.0, "nominal_rate")
}

/// Rebase an index series so `base_period` equals `target_base`.
pub fn rebase_index(
    values: &IndexMap<String, f64>,
    base_period: &str,
    target_base: f64,
) -> Result<IndexMap<String, f64>, String> {
    let base_raw = values
        .get(base_period)
        .copied()
        .ok_or_else(|| format!("base_period '{base_period}' is not in the index series"))?;
    let target = positive(target_base, "target_base")?;
    let base_value = positive(base_raw, &format!("index value for '{base_period}'"))?;
    let mut out = IndexMap::with_capacity(values.len());
    for (period, &val) in values {
        let checked = positive(val, &format!("index value for '{period}'"))?;
        let scaled = finite_result(
            checked / base_value * target,
            &format!("rebased value for '{period}'"),
        )?;
        out.insert(period.clone(), scaled);
    }
    Ok(out)
}

/// Percentage change `(v[t] / v[t - lag]) - 1` in insertion order.
pub fn index_change(
    values: &IndexMap<String, f64>,
    lag: usize,
) -> Result<IndexMap<String, f64>, String> {
    if lag < 1 {
        return Err("lag must be an integer of at least 1".into());
    }
    let mut items = Vec::with_capacity(values.len());
    for (period, &val) in values {
        let checked = positive(val, &format!("index value for '{period}'"))?;
        items.push((period.as_str(), checked));
    }
    let mut out = IndexMap::new();
    for index in lag..items.len() {
        let delta = finite_result(
            items[index].1 / items[index - lag].1 - 1.0,
            &format!("index change for '{}'", items[index].0),
        )?;
        out.insert(items[index].0.to_owned(), delta);
    }
    Ok(out)
}

/// Convert nominal amounts to constant-dollar real amounts at `base_period`.
pub fn deflate_series(
    nominal_values: &IndexMap<String, f64>,
    index_values: &IndexMap<String, f64>,
    base_period: &str,
) -> Result<IndexMap<String, f64>, String> {
    let base_raw = index_values
        .get(base_period)
        .copied()
        .ok_or_else(|| format!("base_period '{base_period}' is not in the index series"))?;
    let base_index = positive(base_raw, &format!("index value for '{base_period}'"))?;
    let mut out = IndexMap::with_capacity(nominal_values.len());
    for (period, &nominal) in nominal_values {
        let amount = finite(nominal, &format!("nominal value for '{period}'"))?;
        let idx_raw = index_values
            .get(period)
            .copied()
            .ok_or_else(|| format!("missing index value for period '{period}'"))?;
        let period_index = positive(idx_raw, &format!("index value for '{period}'"))?;
        let real = finite_result(
            amount * (base_index / period_index),
            &format!("deflated value for '{period}'"),
        )?;
        out.insert(period.clone(), real);
    }
    Ok(out)
}

/// Exact cent split of a nominal price variance into CPI/inflation and real price.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct InflationPriceSplit {
    /// Total nominal price variance in signed integer cents.
    #[serde(rename = "total_price", serialize_with = "money")]
    pub total_price_cents: BigInt,
    /// CPI/inflation share of the price variance in signed integer cents.
    #[serde(rename = "inflation", serialize_with = "money")]
    pub inflation_cents: BigInt,
    /// Residual real-price variance in signed integer cents (`total_price - inflation`).
    #[serde(rename = "real_price", serialize_with = "money")]
    pub real_price_cents: BigInt,
}

fn money<S: Serializer>(cents: &BigInt, serializer: S) -> Result<S::Ok, S::Error> {
    let sign = if cents.sign() == Sign::Minus { "-" } else { "" };
    let digits = cents.magnitude().to_str_radix(10);
    let (whole, fraction) = digits.split_at(digits.len().saturating_sub(2));
    serializer.serialize_str(&format!("{sign}{whole:0>1}.{fraction:0>2}"))
}

struct SignedDecimal {
    coefficient: BigInt,
    scale: u32,
}

fn parse_signed_decimal(text: &str, name: &str) -> Result<SignedDecimal, String> {
    let normalised: String = text.chars().map(decimal_digit).collect();
    let (negative, unsigned) = match normalised.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, normalised.as_str()),
    };
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((_, "")) => {
            return Err(format!(
                "{name} must be written as a plain decimal: '{text}'"
            ));
        }
        Some(parts) => parts,
        None => (unsigned, ""),
    };
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!(
            "{name} must be written as a plain decimal: '{text}'"
        ));
    }
    let scale = u32::try_from(fraction.len()).expect("fractional digits fit in u32");
    let digits = format!("{whole}{fraction}");
    let mut coefficient = BigInt::parse_bytes(digits.as_bytes(), 10)
        .expect("verified non-empty ASCII decimal digits");
    if negative && coefficient != BigInt::ZERO {
        coefficient = -coefficient;
    }
    Ok(SignedDecimal { coefficient, scale })
}

fn pow10(exp: u32) -> BigInt {
    BigInt::from(10_u8).pow(exp)
}

fn round_div_half_away(numerator: &BigInt, denominator: &BigInt) -> BigInt {
    let negative = numerator.sign() == Sign::Minus;
    let abs_num = numerator.magnitude();
    let abs_den = denominator.magnitude();
    let doubled = abs_num * 2_u8 + abs_den;
    let rounded = doubled / (abs_den * 2_u8);
    if negative && rounded != BigUint::ZERO {
        -BigInt::from(rounded)
    } else {
        BigInt::from(rounded)
    }
}

/// Split a nominal PVM price variance into exact-cent inflation and real-price components.
pub fn decompose_price_inflation(
    prior_at_current_units: &str,
    price_variance: &str,
    inflation_rate: &str,
) -> Result<InflationPriceSplit, String> {
    let base = parse_signed_decimal(prior_at_current_units, "prior_at_current_units")?;
    if base.coefficient.sign() == Sign::Minus {
        return Err("prior_at_current_units must be non-negative".into());
    }
    let price = parse_signed_decimal(price_variance, "price_variance")?;
    let rate = parse_signed_decimal(inflation_rate, "inflation_rate")?;
    let rate_den = pow10(rate.scale);
    if rate.coefficient <= -rate_den {
        return Err("inflation_rate must be greater than -1".into());
    }
    let price_num = &price.coefficient * BigInt::from(100_u8);
    let price_den = pow10(price.scale);
    if (&price_num % &price_den) != BigInt::ZERO {
        return Err("price_variance must be in whole cents".into());
    }
    let price_cents = &price_num / &price_den;
    let inflation_num = &base.coefficient * &rate.coefficient * BigInt::from(100_u8);
    let inflation_den = pow10(base.scale + rate.scale);
    let inflation_cents = round_div_half_away(&inflation_num, &inflation_den);
    let real_price_cents = &price_cents - &inflation_cents;
    Ok(InflationPriceSplit {
        total_price_cents: price_cents,
        inflation_cents,
        real_price_cents,
    })
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use indexmap::IndexMap;
    use num_bigint::BigInt;

    use super::*;
    use crate::{
        DriverSeries, SkipReason, abs_series, opex_from_config, payroll_forecast_from_config,
        revenue_from_config, schedules_from_config,
    };

    #[test]
    fn fisher_rebase_change_and_deflate_cover_values_and_edges() {
        let real = real_rate(0.08, 0.03).expect("valid Fisher rate");
        assert!((real - ((1.08 / 1.03) - 1.0)).abs() < 1e-12);
        assert!((nominal_rate(real, 0.03).expect("nominal") - 0.08).abs() < 1e-12);
        assert!(real_rate(-1.0, 0.03).is_err());
        assert!(real_rate(1e308, -0.9).is_err());
        assert!(nominal_rate(-1.0, 0.03).is_err());
        assert!(nominal_rate(0.05, f64::NAN).is_err());
        assert!(nominal_rate(1e308, 1.0).is_err());

        let legacy = IndexMap::from([
            ("2024Q3".to_owned(), 139.1),
            ("2025Q3".to_owned(), 143.6),
            ("2026Q3".to_owned(), 149.2),
        ]);
        let rebased = rebase_index(&legacy, "2025Q3", 100.0).expect("rebased");
        assert!((rebased["2025Q3"] - 100.0).abs() < 1e-12);
        assert!(rebase_index(&legacy, "2020Q1", 100.0).is_err());
        assert!(rebase_index(&legacy, "2025Q3", 0.0).is_err());

        let changes = index_change(&legacy, 1).expect("changes");
        assert_eq!(changes.len(), 2);
        assert!(index_change(&legacy, 0).is_err());
        assert!(index_change(&legacy, 4).expect("short").is_empty());

        let large = IndexMap::from([("2025Q3".to_owned(), 1e307)]);
        let flat = IndexMap::from([("2025Q3".to_owned(), 100.0)]);
        assert!(
            (deflate_series(&large, &flat, "2025Q3").expect("no overflow")["2025Q3"] - 1e307).abs()
                < 1e295
        );
        assert!(deflate_series(&large, &rebased, "2020Q1").is_err());
        assert!(
            deflate_series(
                &IndexMap::from([("2029Q1".to_owned(), 1.0)]),
                &rebased,
                "2025Q3"
            )
            .is_err()
        );
    }

    #[test]
    fn price_inflation_split_and_serialization_edges() {
        let split = decompose_price_inflation("100000.00", "5000.00", "0.032").expect("split");
        assert_eq!(split.total_price_cents, BigInt::from(500_000));
        assert_eq!(split.inflation_cents, BigInt::from(320_000));
        assert_eq!(split.real_price_cents, BigInt::from(180_000));
        let json = serde_json::to_string(&split).expect("serialise");
        assert_eq!(
            json,
            r#"{"total_price":"5000.00","inflation":"3200.00","real_price":"1800.00"}"#
        );

        let neg = decompose_price_inflation("100.00", "-2.00", "-0.01555").expect("neg");
        assert_eq!(neg.inflation_cents, BigInt::from(-156));
        assert_eq!(neg.real_price_cents, BigInt::from(-44));
        assert!(
            serde_json::to_string(&neg)
                .expect("neg json")
                .contains("\"-1.56\"")
        );

        let neg_zero = decompose_price_inflation("1.00", "0.00", "-0.001").expect("neg zero");
        assert_eq!(neg_zero.inflation_cents, BigInt::ZERO);
        assert_eq!(
            decompose_price_inflation("-0", "0", "0")
                .expect("neg zero in")
                .inflation_cents,
            BigInt::ZERO
        );

        for (b, p, r) in [
            ("-1", "0", "0"),
            ("100.", "0", "0"),
            (".5", "0", "0"),
            ("100", "5.001", "0.03"),
            ("100", "5.00", "-1"),
        ] {
            assert!(decompose_price_inflation(b, p, r).is_err(), "{b}/{p}/{r}");
        }
    }

    #[test]
    fn abs_awote_ppi_base_period_and_snapshot_roundtrip() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 18).expect("date");
        let csv = "TIME_PERIOD,REGION,OBS_VALUE,UNIT_MEASURE,REFERENCE BASE PERIOD\n\
                   2025S2,AUS,2010.0,AUD,Sep 2025 = 100.0\n\
                   2026-S1,AUS,2050.5,AUD,Sep 2025 = 100.0\n\
                   0000-S1,AUS,1.0,AUD,\n\
                   2026-S3,AUS,1.0,AUD,\n";
        let dims = IndexMap::from([("REGION".to_owned(), "AUS".to_owned())]);
        let series = abs_series("awote", csv, day, &dims).expect("awote");
        assert_eq!(series.frequency, "S");
        assert_eq!(series.base_period, "Sep 2025 = 100.0");
        assert_eq!(series.data["2025-S2"], 2010.0);
        assert_eq!(series.data["2026-S1"], 2050.5);
        assert_eq!(series.skipped_observations.len(), 2);
        assert_eq!(
            series.skipped_observations[0].reason,
            SkipReason::InvalidPeriod
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let path = series.save_snapshot(dir.path()).expect("save");
        assert_eq!(DriverSeries::load_snapshot(&path).expect("load"), series);

        let ppi_csv = "TIME_PERIOD,REGION,OBS_VALUE\n2026-Q1,AUS,121.4\n";
        assert_eq!(
            abs_series("ppi_final_demand", ppi_csv, day, &dims)
                .expect("ppi")
                .series_id,
            "PPI_FD_H"
        );
        assert!(abs_series("awote", ppi_csv, day, &dims).is_err());

        let mixed = "TIME_PERIOD,REGION,OBS_VALUE,BASE_PERIOD\n\
                     2025-Q3,AUS,143.6,2011-12 = 100\n2025-Q4,AUS,100.32,Sep 2025 = 100.0\n";
        assert!(abs_series("cpi_quarterly", mixed, day, &dims).is_err());
    }

    #[test]
    fn opex_and_payroll_escalation_and_validation() {
        let yaml = "name: EscCo\nstart_month: '2026-07'\nhorizon_months: 13\ntax_rate: 0.25\n\
            channels:\n  - name: Core\n    annual_revenue: 120000\n    seasonality: [1,1,1,1,1,1,1,1,1,1,1,1]\n    cogs_pct: 0.2\n\
            opex:\n  - name: Rent\n    kind: fixed\n    monthly_amount: 1000\n    escalation_rate: 0.04\n\
            working_capital:\n  dso_days: 30\n  dpo_days: 30\n  dio_days: 0\n";
        let sched = schedules_from_config(yaml).expect("schedules");
        assert_eq!(sched.opex["2026-07"]["Rent"].as_f64(), Some(1000.0));
        assert_eq!(sched.opex["2027-07"]["Rent"].as_f64(), Some(1040.0));
        let rev = revenue_from_config(yaml).expect("rev");
        assert_eq!(
            opex_from_config(yaml, &rev).expect("opex")["2027-07"]["Rent"].as_f64(),
            Some(1040.0)
        );

        let bad_var = yaml.replace("kind: fixed", "kind: variable");
        assert!(schedules_from_config(&bad_var).is_err());
        let bad_rate = yaml.replace("escalation_rate: 0.04", "escalation_rate: -1.0");
        assert!(schedules_from_config(&bad_rate).is_err());

        let py = "months: ['2025-06', '2025-07', '2026-07']\nroles:\n\
            - name: A\n  annual_salary: 120000\n  annual_escalation_rate: 0.04\n  escalation_month: 7\n\
            - name: B\n  annual_salary: 60000\n  start_month: '2025-07'\n  annual_escalation_rate: 0.05\n  escalation_month: 7\n";
        let rows = payroll_forecast_from_config(py).expect("payroll");
        assert!((rows[0].payroll.gross_wages - 10_000.0).abs() < 1e-9);
        assert!((rows[1].payroll.gross_wages - 15_400.0).abs() < 1e-9);
        assert!(
            (rows[2].payroll.gross_wages - (10_000.0 * 1.04 * 1.04 + 5_000.0 * 1.05)).abs() < 1e-9
        );

        assert!(
            payroll_forecast_from_config(
                &py.replace("escalation_month: 7", "escalation_month: 13")
            )
            .is_err()
        );
        assert!(
            payroll_forecast_from_config(&py.replace(
                "annual_escalation_rate: 0.04",
                "annual_escalation_rate: -1.0"
            ))
            .is_err()
        );
        assert!(
            payroll_forecast_from_config(
                "months: []\nroles:\n- name: EmptyMonthRole\n  annual_salary: 60000\n"
            )
            .expect("empty")
            .is_empty()
        );
    }
}
