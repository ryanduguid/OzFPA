use std::{
    cmp::Ordering,
    fmt::{self, Write},
};

use bigdecimal::{BigDecimal, RoundingMode, Zero};
use serde::{Serialize, Serializer};

use crate::role_payments::decimal_spelling;

const PRECISION: i64 = 28;
const MAX_ADJUSTED: i64 = 999_999;
const MAX_SCALE: i64 = MAX_ADJUSTED + PRECISION - 1;
const CONSTRUCTOR_MAX: i64 = 999_999_999_999_999_999;
const CONSTRUCTOR_MIN: i64 = 1 - 2 * CONSTRUCTOR_MAX;

#[derive(Clone, Debug)]
pub(crate) struct Decimal {
    value: BigDecimal,
    negative_zero: bool,
}

#[derive(Debug)]
pub(crate) enum DecimalError {
    Syntax,
    NonFinite,
}

#[derive(Debug)]
pub(crate) enum CentsError {
    TooWide,
    Fractional,
}

impl Decimal {
    pub(crate) fn parse(input: &str) -> Result<Self, DecimalError> {
        use DecimalError::{NonFinite, Syntax};
        let text = decimal_spelling(input);
        let unsigned = text.strip_prefix(['+', '-']).unwrap_or(&text);
        if unsigned
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
        {
            let lower = unsigned.to_ascii_lowercase();
            if matches!(lower.as_str(), "inf" | "infinity")
                || lower
                    .strip_prefix("snan")
                    .or_else(|| lower.strip_prefix("nan"))
                    .is_some_and(|tail| tail.bytes().all(|byte| byte.is_ascii_digit()))
            {
                return Err(NonFinite);
            }
        }
        let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
            Some((mantissa, exponent)) => (mantissa, exponent.parse::<i64>().map_err(|_| Syntax)?),
            None => (unsigned, 0),
        };
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        if mantissa.is_empty()
            || (whole.is_empty() && fraction.is_empty())
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|byte| byte.is_ascii_digit())
        {
            return Err(Syntax);
        }
        let fraction_digits = i64::try_from(fraction.len()).map_err(|_| Syntax)?;
        let exponent = exponent.checked_sub(fraction_digits).ok_or(Syntax)?;
        if !(CONSTRUCTOR_MIN..=CONSTRUCTOR_MAX).contains(&exponent) {
            return Err(Syntax);
        }
        let value: BigDecimal = text.parse().map_err(|_| Syntax)?;
        if !value.is_zero() && adjusted(&value) > CONSTRUCTOR_MAX {
            return Err(Syntax);
        }
        let negative_zero = value.is_zero() && text.starts_with('-');
        Ok(Self {
            value,
            negative_zero,
        })
    }

    pub(crate) fn zero() -> Self {
        Self {
            value: BigDecimal::zero(),
            negative_zero: false,
        }
    }

    pub(crate) fn is_negative(&self) -> bool {
        self.value.sign() == bigdecimal::num_bigint::Sign::Minus
    }

    pub(crate) fn same_value(&self, other: &Self) -> bool {
        self.value == other.value
    }

    pub(crate) fn abs_le(&self, other: &Self) -> bool {
        self.value.abs() <= other.value
    }

    pub(crate) fn subtract(&self, other: &Self) -> Result<(Self, bool), String> {
        let negated = Self {
            value: -&other.value,
            negative_zero: other.value.is_zero() && !other.negative_zero,
        };
        self.add(&negated)
    }

    pub(crate) fn add(&self, other: &Self) -> Result<(Self, bool), String> {
        let (left, right) = (&self.value, &other.value);
        let scale = left
            .fractional_digit_count()
            .max(right.fractional_digit_count());
        if left.is_zero() && right.is_zero() {
            let value = BigDecimal::new(0.into(), scale.clamp(-MAX_ADJUSTED, MAX_SCALE));
            return Ok((
                Self {
                    value,
                    negative_zero: self.negative_zero && other.negative_zero,
                },
                false,
            ));
        }
        if left.is_zero() || right.is_zero() {
            let nonzero = if left.is_zero() { right } else { left };
            let target = scale.min(rounding_scale(nonzero));
            return if target > nonzero.fractional_digit_count() {
                round(nonzero.with_scale_round(target, RoundingMode::HalfEven))
            } else {
                round(nonzero.clone())
            };
        }
        let (larger, smaller) = if adjusted(left) >= adjusted(right) {
            (left, right)
        } else {
            (right, left)
        };
        // A distant addend can affect a rounding tie or a borrow. Retain its sign
        // below the rounding place and below every digit in the larger operand.
        let sticky_scale =
            (PRECISION + 1 - adjusted(larger)).max(larger.fractional_digit_count() + 1);
        let shortened = adjusted(smaller) < -sticky_scale;
        let sum = if shortened {
            let unit = if smaller.sign() == bigdecimal::num_bigint::Sign::Minus {
                -1
            } else {
                1
            };
            larger + BigDecimal::new(unit.into(), sticky_scale)
        } else {
            larger + smaller
        };
        let (value, inexact) = round(sum)?;
        Ok((value, inexact || shortened))
    }

    pub(crate) fn cents(&self) -> Result<i128, CentsError> {
        if !self.value.is_zero() && adjusted(&self.value) > PRECISION - 3 {
            return Err(CentsError::TooWide);
        }
        let rounded = self.value.with_scale_round(2, RoundingMode::HalfEven);
        if rounded.digits() > PRECISION as u64 {
            return Err(CentsError::TooWide);
        }
        if rounded != self.value {
            return Err(CentsError::Fractional);
        }
        rounded
            .as_bigint_and_exponent()
            .0
            .try_into()
            .map_err(|_| CentsError::TooWide)
    }

    pub(crate) fn cash_cents(&self) -> Option<(i128, bool)> {
        let cents = self.half_up(false)?;
        Some((
            cents,
            cents == 0 && (self.negative_zero || self.is_negative()),
        ))
    }

    pub(crate) fn rounded_cents_half_up(&self) -> Option<i128> {
        self.half_up(true)
    }

    fn half_up(&self, round_significant_digits: bool) -> Option<i128> {
        let exponent = adjusted(&self.value);
        if self.value.is_zero() || exponent < -3 {
            return Some(0);
        }
        if exponent > PRECISION - 3 {
            return None;
        }
        // The figure checker first multiplies by 100 in the 28-digit Decimal
        // context. Cash rounds directly, so a near tie stays on its own side.
        let rounded;
        let value = if round_significant_digits {
            rounded = round(self.value.clone()).ok()?.0;
            &rounded.value
        } else {
            &self.value
        };
        let cents = value.with_scale_round(2, RoundingMode::HalfUp);
        if cents.digits() > PRECISION as u64 {
            return None;
        }
        cents.as_bigint_and_exponent().0.try_into().ok()
    }
}

fn adjusted(value: &BigDecimal) -> i64 {
    value.digits() as i64 - 1 - value.fractional_digit_count()
}

fn rounding_scale(value: &BigDecimal) -> i64 {
    (PRECISION - 1 - adjusted(value)).min(MAX_SCALE)
}

fn round(value: BigDecimal) -> Result<(Decimal, bool), String> {
    if value.is_zero() {
        let scale = value
            .fractional_digit_count()
            .clamp(-MAX_ADJUSTED, MAX_SCALE);
        return Ok((
            Decimal {
                value: BigDecimal::new(0.into(), scale),
                negative_zero: false,
            },
            false,
        ));
    }
    let scale = rounding_scale(&value);
    let mut result = if scale < value.fractional_digit_count() {
        value.with_scale_round(scale, RoundingMode::HalfEven)
    } else {
        value.clone()
    };
    if result.digits() > PRECISION as u64 {
        result = result.with_scale_round(scale - 1, RoundingMode::HalfEven);
    }
    if !result.is_zero() && adjusted(&result) > MAX_ADJUSTED {
        return Err("Overflow".into());
    }
    let inexact = result != value;
    let negative_zero = result.is_zero() && value.sign() == bigdecimal::num_bigint::Sign::Minus;
    Ok((
        Decimal {
            value: result,
            negative_zero,
        },
        inexact,
    ))
}

impl fmt::Display for Decimal {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (coefficient, scale) = self.value.as_bigint_and_exponent();
        if self.negative_zero || self.is_negative() {
            output.write_char('-')?;
        }
        let digits = coefficient.magnitude().to_str_radix(10);
        let length = digits.len() as i64;
        let exponent = length - scale - 1;
        if scale < 0 || exponent < -6 {
            decimal_point(output, &digits, 1)?;
            return write!(output, "E{exponent:+}");
        }
        decimal_point(output, &digits, length - scale)
    }
}

impl Serialize for Decimal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

fn decimal_point(output: &mut impl Write, digits: &str, position: i64) -> fmt::Result {
    match position.cmp(&0) {
        Ordering::Less | Ordering::Equal => {
            output.write_str("0.")?;
            for _ in position..0 {
                output.write_char('0')?;
            }
            output.write_str(digits)
        }
        Ordering::Greater => {
            let position = position as usize;
            let (left, right) = digits.split_at(position.min(digits.len()));
            output.write_str(left)?;
            for _ in digits.len()..position {
                output.write_char('0')?;
            }
            if !right.is_empty() {
                output.write_char('.')?;
                output.write_str(right)?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adding_a_distant_nonzero_amount_changes_a_half_even_tie() {
        let halfway = Decimal::parse("1234567890123456789012345678.5").unwrap();
        let tiny = Decimal::parse("1e-1999999999999999997").unwrap();
        let (above, inexact) = halfway.add(&tiny).unwrap();
        assert!(inexact);
        assert_eq!(above.to_string(), "1234567890123456789012345679");
        let (below, inexact) = halfway.subtract(&tiny).unwrap();
        assert!(inexact);
        assert_eq!(below.to_string(), "1234567890123456789012345678");
        assert!(Decimal::parse("1e-1999999999999999998").is_err());
    }
}
