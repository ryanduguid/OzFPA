//! Exact binary arithmetic for divestiture and leverage.

use bigdecimal::ToPrimitive;
use num_bigint::{BigInt, BigUint, Sign};

use crate::forecast_review::Number;

pub(super) const AMOUNT_SCALE: i64 = 1074;
const FRACTION_BITS: i64 = 52;
const LEADING_BIT: u64 = 1 << FRACTION_BITS;

pub(super) fn unsupported(label: &str) -> String {
    format!("{label} must be finite and within the supported numeric range")
}

/// Count the smallest subnormal units in a finite binary64 number.
pub(super) fn subnormal_units(value: f64) -> BigInt {
    let bits = value.to_bits();
    let exponent = ((bits >> FRACTION_BITS) & 0x7ff) as usize;
    let fraction = bits & (LEADING_BIT - 1);
    let significand = fraction | if exponent == 0 { 0 } else { LEADING_BIT };
    let magnitude = BigUint::from(significand) << exponent.saturating_sub(1);
    let sign = if value.is_sign_negative() {
        Sign::Minus
    } else {
        Sign::Plus
    };
    BigInt::from_biguint(sign, magnitude)
}

pub(super) fn exact(number: Number) -> BigInt {
    match number {
        Number::Integer(value) => value << AMOUNT_SCALE as usize,
        Number::Float(value) => subnormal_units(value),
    }
}

/// Round numerator / denominator * 2^-scale once to binary64.
/// The callers supply a positive denominator and a scale of at least 1074.
pub(super) fn rounded(
    numerator: &BigInt,
    denominator: usize,
    scale: i64,
    label: &str,
) -> Result<f64, String> {
    let signed = numerator.sign();
    if signed == Sign::NoSign {
        return Ok(0.0);
    }
    let numerator = numerator.magnitude();
    let denominator = BigUint::from(denominator);
    let difference = numerator.bits() as i64 - denominator.bits() as i64;
    let below = if difference < 0 {
        (numerator << (-difference as usize)) < denominator
    } else {
        numerator < &(&denominator << difference as usize)
    };
    let exponent = difference - i64::from(below) - scale;
    if !(-1075..=1023).contains(&exponent) {
        return Err(unsupported(label));
    }

    // Round in units of the least significant bit, including at the subnormal boundary.
    let shift = (exponent - FRACTION_BITS).max(-AMOUNT_SCALE) + scale;
    let divisor = denominator << shift as usize;
    let quotient = numerator / &divisor;
    let twice_remainder = (numerator - &quotient * &divisor) << 1_usize;
    let significand = quotient.to_u64().expect("binary64 significand fits in u64");
    let significand = significand
        + u64::from(
            twice_remainder > divisor
                || (twice_remainder == divisor && !significand.is_multiple_of(2)),
        );
    let biased = if exponent >= -1022 {
        ((exponent + 1022) as u64) << FRACTION_BITS
    } else {
        0
    };
    // The implicit leading bit sets the normal exponent. Any carry increments it.
    let sign = u64::from(signed == Sign::Minus) << 63;
    let value = f64::from_bits(sign | (biased + significand));
    if value.is_finite() && value != 0.0 {
        Ok(value)
    } else {
        Err(unsupported(label))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_subnormal_ties_and_carry_to_the_smallest_normal() {
        let calculate = |numerator: &BigInt| rounded(numerator, 2, AMOUNT_SCALE, "amount");
        for sign in [1, -1] {
            assert!(calculate(&BigInt::from(sign)).is_err());
            assert_eq!(
                calculate(&BigInt::from(3 * sign)).unwrap(),
                f64::from_bits(2) * f64::from(sign)
            );
            let largest_halfway = (BigInt::from(sign) << 53_u32) - sign;
            assert_eq!(
                calculate(&largest_halfway).unwrap(),
                f64::MIN_POSITIVE * f64::from(sign)
            );
        }
    }

    #[test]
    fn rounds_at_the_finite_limit() {
        let calculate = |numerator: &BigInt| rounded(numerator, 1, AMOUNT_SCALE, "amount");
        let halfway: BigInt = subnormal_units(f64::MAX) + (BigInt::from(1) << 2044_u32);
        for sign in [1, -1] {
            assert_eq!(
                calculate(&((&halfway - 1_i32) * sign)).unwrap(),
                f64::MAX * f64::from(sign)
            );
            assert!(calculate(&(&halfway * sign)).is_err());
            assert!(calculate(&(BigInt::from(sign) << 2098_u32)).is_err());
        }
    }
}
