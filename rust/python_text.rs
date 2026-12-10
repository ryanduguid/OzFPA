//! Python-compatible spelling for the receipts, diagnostics and saved amounts.

use std::{borrow::Cow, fmt::Write};

// Python float() accepts Unicode decimal digits and single underscores between
// digits. Callers decide whether a non-finite result is meaningful.
pub(crate) fn parse_float(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_ascii() && !text.contains('_') {
        return text.parse().ok();
    }
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().map(decimal_digit).peekable();
    while let Some(ch) = chars.next() {
        if ch != '_' {
            plain.push(ch);
        } else if !plain.as_bytes().last().is_some_and(u8::is_ascii_digit)
            || !chars.peek().is_some_and(char::is_ascii_digit)
        {
            return None;
        }
    }
    plain.parse().ok()
}

use chrono::{Datelike, NaiveDate};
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

pub(crate) fn iso_date(text: &str) -> Option<NaiveDate> {
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'W' | b'-'))
    {
        return None;
    }
    let day = match text.as_bytes() {
        [_, _, _, _, b'-', b'W', _, _, b'-', _] => NaiveDate::parse_from_str(text, "%G-W%V-%u"),
        [_, _, _, _, b'-', b'W', _, _] => {
            NaiveDate::parse_from_str(&format!("{text}-1"), "%G-W%V-%u")
        }
        [_, _, _, _, b'W', _, _, _] => NaiveDate::parse_from_str(text, "%GW%V%u"),
        [_, _, _, _, b'W', _, _] => NaiveDate::parse_from_str(&format!("{text}1"), "%GW%V%u"),
        [_, _, _, _, b'-', _, _, b'-', _, _] => NaiveDate::parse_from_str(text, "%Y-%m-%d"),
        [_, _, _, _, _, _, _, _] => NaiveDate::parse_from_str(text, "%Y%m%d"),
        _ => return None,
    }
    .ok()?;
    (1..=9999).contains(&day.year()).then_some(day)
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
