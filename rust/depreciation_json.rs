use std::{borrow::Cow, fmt::Write};

use indexmap::IndexMap;

use serde::{Serialize, Serializer, ser::Error};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use unicode_general_category::get_general_category;

pub(super) type Object<'a> = IndexMap<String, &'a RawValue>;

pub(super) fn raw(value: Option<&RawValue>) -> &str {
    value.map_or("null", RawValue::get)
}

pub(super) fn kind(value: Option<&RawValue>) -> &'static str {
    let text = raw(value);
    match text.as_bytes()[0] {
        b'n' => "NoneType",
        b'f' | b't' => "bool",
        b'"' => "str",
        b'[' => "list",
        b'{' => "dict",
        _ if text.contains(['.', 'e', 'E']) => "float",
        _ => "int",
    }
}

pub(super) fn string(value: Option<&RawValue>) -> Option<String> {
    serde_json::from_str::<String>(raw(value)).ok()
}

pub(super) fn quote(text: &str) -> String {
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
            // Python repr escapes Unicode categories C and Z, except ASCII space.
            ch if ch != ' '
                && get_general_category(ch)
                    .abbreviation()
                    .starts_with(['C', 'Z']) =>
            {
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

pub(super) fn describe(value: Option<&RawValue>, quoted: bool) -> String {
    let source = raw(value);
    match source {
        "null" => "None".into(),
        "true" => "True".into(),
        "false" => "False".into(),
        _ => match kind(value) {
            "str" => {
                let text = string(value).unwrap_or_else(|| source.into());
                if quoted { quote(&text) } else { text }
            }
            "float" => source.parse::<f64>().map_or_else(
                |_| source.into(),
                |number| {
                    if number.is_finite() {
                        float_text(number)
                    } else {
                        number.to_string()
                    }
                },
            ),
            "list" | "dict" => {
                let mut rendered = String::new();
                render(value.expect("container value"), &mut rendered, true)
                    .map_or_else(|_| source.into(), |()| rendered)
            }
            "int" if source == "-0" => "0".into(),
            _ => source.into(),
        },
    }
}

pub(super) fn schema_supported(value: Option<&RawValue>) -> bool {
    string(value).is_some_and(|schema| {
        matches!(
            schema.as_str(),
            "calculation-evidence/1" | "lodgeit-calculation-evidence/1"
        )
    })
}

pub(super) fn truthy(value: Option<&RawValue>) -> bool {
    let source = raw(value);
    match kind(value) {
        "NoneType" => false,
        "bool" => source == "true",
        "str" => string(value).is_some_and(|s| !s.is_empty()),
        "int" => !matches!(source, "0" | "-0"),
        "float" => source.parse::<f64>().is_ok_and(|number| number != 0.0),
        _ => source[1..source.len() - 1]
            .bytes()
            .any(|byte| !byte.is_ascii_whitespace()),
    }
}

// Python's decoder accepts these legacy literals, but its canonical hash
// rejects all non-finite numbers. Substitute overflow literals outside strings
// so the same refusal applies only when a value survives in the sealed block.
pub(super) fn legacy_constants(source: &str) -> Cow<'_, str> {
    if !source.contains("NaN") && !source.contains("Infinity") {
        return Cow::Borrowed(source);
    }
    let bytes = source.as_bytes();
    let mut changed = String::new();
    let (mut quoted, mut index, mut last) = (false, 0, 0);
    while let Some(&byte) = bytes.get(index) {
        if byte == b'"' {
            quoted = !quoted;
        } else if quoted && byte == b'\\' {
            index += 2;
            continue;
        } else if !quoted
            && matches!(byte, b'N' | b'I' | b'-')
            && (index == 0
                || matches!(
                    bytes[index - 1],
                    b'[' | b',' | b':' | b' ' | b'\t' | b'\r' | b'\n'
                ))
        {
            let suffix = &source[index..];
            let start = index;
            for (token, replacement) in [
                ("NaN", "1e9999"),
                ("Infinity", "1e9999"),
                ("-Infinity", "-1e9999"),
            ] {
                let end = index + token.len();
                if suffix.starts_with(token)
                    && bytes.get(end).is_none_or(|byte| {
                        matches!(byte, b']' | b'}' | b',' | b' ' | b'\t' | b'\r' | b'\n')
                    })
                {
                    changed.push_str(&source[last..index]);
                    changed.push_str(replacement);
                    last = end;
                    index = end;
                    break;
                }
            }
            if index != start {
                continue;
            }
        }
        index += 1;
    }
    if last == 0 {
        Cow::Borrowed(source)
    } else {
        changed.push_str(&source[last..]);
        Cow::Owned(changed)
    }
}

pub(super) fn digest(calculation: &RawValue) -> Result<String, String> {
    let mut bytes = String::new();
    render(calculation, &mut bytes, false)?;
    Ok(sha256(bytes.as_bytes()))
}

pub(super) fn sha256(bytes: &[u8]) -> String {
    let mut digest = String::with_capacity(64);
    for byte in Sha256::digest(bytes).iter() {
        write!(digest, "{byte:02x}").expect("write to String");
    }
    digest
}

enum RenderToken<'a> {
    Value(&'a RawValue),
    Key(String),
    Punctuation(&'static str),
}

// Keep JSON integers intact and interpret only floating literals as binary64.
// An explicit stack also handles nested evidence without growing the call stack.
fn render(value: &RawValue, output: &mut String, python: bool) -> Result<(), String> {
    use RenderToken::{Key, Punctuation, Value};
    let comma = if python { ", " } else { "," };
    let mut depth = 0;
    let mut pending = vec![Value(value)];
    while let Some(token) = pending.pop() {
        match token {
            Punctuation(text) => {
                if matches!(text, "}" | "]") {
                    depth -= 1;
                }
                output.push_str(text);
            }
            Key(key) => {
                if python {
                    output.push_str(&quote(&key));
                    output.push_str(": ");
                } else {
                    output.push_str(&serde_json::to_string(&key).expect("serialize JSON string"));
                    output.push(':');
                }
            }
            Value(value) => {
                let kind = kind(Some(value));
                if matches!(kind, "dict" | "list") {
                    depth += 1;
                    if depth > 1000 {
                        return Err("JSON nesting exceeds 1000 levels".into());
                    }
                }
                match kind {
                    "dict" => {
                        let mut entries: Object<'_> =
                            serde_json::from_str(value.get()).map_err(|error| error.to_string())?;
                        if !python {
                            entries.sort_unstable_keys();
                        }
                        output.push('{');
                        pending.push(Punctuation("}"));
                        for (index, (key, value)) in entries.into_iter().enumerate().rev() {
                            pending.push(Value(value));
                            pending.push(Key(key));
                            if index != 0 {
                                pending.push(Punctuation(comma));
                            }
                        }
                    }
                    "list" => {
                        let items: Vec<&RawValue> =
                            serde_json::from_str(value.get()).map_err(|error| error.to_string())?;
                        output.push('[');
                        pending.push(Punctuation("]"));
                        for (index, value) in items.into_iter().enumerate().rev() {
                            pending.push(Value(value));
                            if index != 0 {
                                pending.push(Punctuation(comma));
                            }
                        }
                    }
                    _ if python => output.push_str(&describe(Some(value), true)),
                    "str" => {
                        let decoded: String =
                            serde_json::from_str(value.get()).map_err(|error| error.to_string())?;
                        output.push_str(
                            &serde_json::to_string(&decoded).expect("serialize JSON string"),
                        );
                    }
                    "float" => {
                        let number = value
                            .get()
                            .parse::<f64>()
                            .map_err(|error| error.to_string())?;
                        if !number.is_finite() {
                            return Err("Out of range float values are not JSON compliant".into());
                        }
                        output.push_str(&float_text(number));
                    }
                    "int" if value.get() == "-0" => output.push('0'),
                    _ => output.push_str(value.get()),
                }
            }
        }
    }
    Ok(())
}

// Ryū and Python both select the nearest shortest round trip, with ties to
// even. Python switches to exponent form one place sooner and pads exponents.
pub(super) fn float_text(value: f64) -> String {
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

pub(super) fn forecast_float<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if !value.is_finite() {
        return Err(S::Error::custom("forecast amount must be finite"));
    }
    let wire = RawValue::from_string(float_text(*value)).map_err(S::Error::custom)?;
    wire.serialize(serializer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_renders_the_last_value_in_original_key_order() {
        let label = r#"{"z":false, "asset":"Old", "asset":"Plant", "a":["caf\u00e9", -0.0, null]}"#;
        let raw = serde_json::from_str(label).unwrap();
        assert_eq!(
            describe(Some(raw), false),
            "{'z': False, 'asset': 'Plant', 'a': ['café', -0.0, None]}"
        );
        let expected = r#"{"a":["café",-0.0,null],"asset":"Plant","z":false}"#;
        let mut written = String::new();
        render(raw, &mut written, false).unwrap();
        assert_eq!(written, expected);
    }

    #[test]
    fn python_escapes_separators_and_format_characters_but_keeps_combining_marks() {
        assert_eq!(
            quote("a\u{a0}\u{ad}\u{200b}e\u{0301}\u{e0001}"),
            "'a\\xa0\\xad\\u200be\u{0301}\\U000e0001'"
        );
    }

    #[test]
    fn canonicalises_nested_arrays_beyond_128_levels() {
        let text = format!("{}0{}", "[".repeat(360), "]".repeat(360));
        let raw = serde_json::from_str(&text).unwrap();
        let mut written = String::new();
        render(raw, &mut written, false).unwrap();
        assert_eq!(written, text);
    }
}
