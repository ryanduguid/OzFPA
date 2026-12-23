//! Python-compatible spelling for the receipts, diagnostics and saved amounts.

use std::{borrow::Cow, fmt::Write};

// Python float() accepts Unicode decimal digits and single underscores between
// digits. Callers decide whether a non-finite result is meaningful.
pub(crate) fn parse_float(text: &str) -> Option<f64> {
    numeric_text(text)?.parse().ok()
}

use jiff::{civil::Date, fmt::strtime};
use unicode_general_category::get_general_category;

// The zero of each Unicode 18.0 decimal digit set (Numeric_Type=Decimal).
// https://www.unicode.org/Public/18.0.0/ucd/extracted/DerivedNumericType.txt
const DECIMAL_ZEROES: [u32; 77] = [
    0x30, 0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66,
    0xDE6, 0xE50, 0xED0, 0xF20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90,
    0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0, 0xFF10,
    0x104A0, 0x10D30, 0x10D40, 0x11066, 0x110F0, 0x11136, 0x111D0, 0x112F0, 0x11450, 0x114D0,
    0x11650, 0x116C0, 0x116D0, 0x116DA, 0x11730, 0x118E0, 0x11950, 0x11BF0, 0x11C50, 0x11D50,
    0x11DA0, 0x11DE0, 0x11F50, 0x16130, 0x16A60, 0x16AC0, 0x16B50, 0x16D70, 0x1CCF0, 0x1D7CE,
    0x1D7D8, 0x1D7E2, 0x1D7EC, 0x1D7F6, 0x1E140, 0x1E2F0, 0x1E4F0, 0x1E5F1, 0x1E950, 0x1FBF0,
];

pub(crate) fn decimal_digit(ch: char) -> char {
    let code = u32::from(ch);
    let index = DECIMAL_ZEROES.partition_point(|&zero| zero <= code);
    if index != 0 && code - DECIMAL_ZEROES[index - 1] < 10 {
        return char::from(b'0' + (code - DECIMAL_ZEROES[index - 1]) as u8);
    }
    ch
}

pub(crate) fn numeric_text(text: &str) -> Option<Cow<'_, str>> {
    let text = text.trim();
    if text.is_ascii() && !text.contains('_') {
        return Some(Cow::Borrowed(text));
    }
    let mut digits = text.chars().map(decimal_digit).peekable();
    let mut output = String::with_capacity(text.len());
    let mut previous_digit = false;
    while let Some(ch) = digits.next() {
        if ch == '_' {
            if !(previous_digit && digits.peek().is_some_and(char::is_ascii_digit)) {
                return None;
            }
        } else {
            output.push(ch);
        }
        previous_digit = ch.is_ascii_digit();
    }
    Some(Cow::Owned(output))
}

pub(crate) fn iso_date(text: &str) -> Option<Date> {
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'W' | b'-'))
    {
        return None;
    }
    let parse = |fmt: &str, value: &str| strtime::parse(fmt, value).and_then(|tm| tm.to_date());
    let day = match text.as_bytes() {
        [_, _, _, _, b'-', b'W', _, _, b'-', _] => parse("%G-W%V-%u", text),
        [_, _, _, _, b'-', b'W', _, _] => parse("%G-W%V-%u", &format!("{text}-1")),
        [_, _, _, _, b'W', _, _, _] => parse("%GW%V%u", text),
        [_, _, _, _, b'W', _, _] => parse("%GW%V%u", &format!("{text}1")),
        [_, _, _, _, b'-', _, _, b'-', _, _] => parse("%Y-%m-%d", text),
        [_, _, _, _, _, _, _, _] => parse("%Y%m%d", text),
        _ => return None,
    }
    .ok()?;
    (1..=9999).contains(&day.year()).then_some(day)
}

/// A year, month and day, in years that `Date` may not hold.
pub(crate) type DateFields = (i32, i8, i8);

/// Read `YEAR-MONTH-DAY` where the type of a field, not a stricter reader, sets
/// the spelling. The month and day take 1 or 2 digits and the year up to 4, or
/// any number after a sign. Spaces may surround each number.
pub(crate) fn date_fields(text: &str) -> Result<DateFields, &'static str> {
    const OUT_OF_RANGE: &str = "input is out of range";

    fn unexpected(rest: &str) -> &'static str {
        if rest.is_empty() {
            "premature end of input"
        } else {
            "input contains invalid characters"
        }
    }

    fn number(text: &str, width: usize) -> Result<(i32, &str), &'static str> {
        let digits = text
            .bytes()
            .take(width)
            .take_while(u8::is_ascii_digit)
            .count();
        if digits == 0 {
            return Err(unexpected(text));
        }
        let value = text[..digits].parse().map_err(|_| OUT_OF_RANGE)?;
        Ok((value, &text[digits..]))
    }

    fn next_field(text: &str, last: i32) -> Result<(i8, &str), &'static str> {
        let text = text.trim_start();
        let text = text.strip_prefix('-').ok_or_else(|| unexpected(text))?;
        let (value, rest) = number(text.trim_start(), 2)?;
        if !(1..=last).contains(&value) {
            return Err(OUT_OF_RANGE);
        }
        Ok((value as i8, rest))
    }

    let text = text.trim_start();
    let (year, rest) = match text.strip_prefix(['-', '+']) {
        Some(signed) => number(signed, usize::MAX)?,
        None => number(text, 4)?,
    };
    let year = if text.starts_with('-') { -year } else { year };
    let (month, rest) = next_field(rest, 12)?;
    let (day, rest) = next_field(rest, 31)?;
    if !rest.trim_start().is_empty() {
        return Err("trailing input");
    }
    // The calendar repeats every 400 years.
    let like = 2000 + year.rem_euclid(400);
    if !(-262_143..=262_142).contains(&year) || Date::new(like as i16, month, day).is_err() {
        return Err(OUT_OF_RANGE);
    }
    Ok((year, month, day))
}

pub(crate) fn to_date((year, month, day): DateFields) -> Option<Date> {
    Date::new(i16::try_from(year).ok()?, month, day).ok()
}

/// Write a date with a sign and at least 4 digits when its year is outside 0 to 9999.
pub(crate) fn date_text((year, month, day): DateFields) -> String {
    if (0..=9999).contains(&year) {
        format!("{year:04}-{month:02}-{day:02}")
    } else {
        format!("{year:+05}-{month:02}-{day:02}")
    }
}

pub(crate) fn printable(ch: char) -> bool {
    ch == ' '
        || !get_general_category(ch)
            .abbreviation()
            .starts_with(['C', 'Z'])
}

pub(crate) fn quote(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut output = String::from(quote);
    for ch in text.chars() {
        match ch {
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            ch if ch == quote => {
                output.push('\\');
                output.push(ch);
            }
            ch if !printable(ch) => {
                match u32::from(ch) {
                    code @ 0..=0xff => write!(output, "\\x{code:02x}"),
                    code @ 0x100..=0xffff => write!(output, "\\u{code:04x}"),
                    code => write!(output, "\\U{code:08x}"),
                }
                .expect("write to String");
            }
            _ => output.push(ch),
        }
    }
    output.push(quote);
    output
}

// Ryū and Python both select the nearest shortest round trip, with ties to
// even. Python switches to exponent form one place sooner and pads exponents.
pub(crate) fn float_text(value: f64) -> String {
    let mut buffer = ryu::Buffer::new();
    let raw = buffer.format_finite(value);
    if let Some((mantissa, exponent)) = raw.split_once('e') {
        let exponent: i16 = exponent.parse().expect("binary64 exponent");
        return format!("{mantissa}e{exponent:+03}");
    }
    let (sign, magnitude) = raw.strip_prefix('-').map_or(("", raw), |rest| ("-", rest));
    if let Some(digits) = magnitude.strip_prefix("0.0000") {
        let (first, rest) = digits.split_at(1);
        if rest.is_empty() {
            return format!("{sign}{first}e-05");
        }
        return format!("{sign}{first}.{rest}e-05");
    }
    raw.into()
}
