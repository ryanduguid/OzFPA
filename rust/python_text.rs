//! Python-compatible spelling for the receipts, diagnostics and saved amounts.

use std::fmt::Write;

use chrono::{Datelike, NaiveDate};
use unicode_general_category::get_general_category;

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
