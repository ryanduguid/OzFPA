//! Interpret existing Python workspace YAML without changing its quoted values.

use crate::cash13_exports::yaml_label;
use jiff::civil::{Date, Time};
use regex::Regex;
use saphyr_parser::{Event, Parser, ScalarStyle, Span};
use serde::{Deserialize, Deserializer, de};
use std::{borrow::Cow, sync::LazyLock};
use yaml_serde::Value;

pub(crate) fn numeric_scalar(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_bool().map(|flag| f64::from(u8::from(flag))))
}

pub(crate) fn numeric_string(text: &str) -> Option<Cow<'_, str>> {
    if !text.contains('_') {
        return Some(Cow::Borrowed(text.trim()));
    }
    if text.starts_with('_') || text.ends_with('_') || text.contains("__") {
        return None;
    }
    Some(Cow::Owned(text.replace('_', "")))
}

/// Parse a workspace record with the scalar rules used by existing Python workspaces.
///
/// # Errors
///
/// Returns an error when the YAML or requested record schema is invalid.
pub fn saved_record<T: de::DeserializeOwned>(contents: &str) -> Result<T, String> {
    T::deserialize(SavedValue(saved_value(contents)?)).map_err(|error| error.to_string())
}

// Earlier native corrections and connector manifests left labels such as
// `1:20` and `<<` unquoted. New writers quote them for Python as well.
pub(crate) fn labelled_record<T: de::DeserializeOwned>(contents: &str) -> Result<T, String> {
    let value = parse_saved_value(contents, Document::Labels)?;
    T::deserialize(SavedValue(value)).map_err(|error| error.to_string())
}

pub(crate) fn saved_value(contents: &str) -> Result<Value, String> {
    parse_saved_value(contents, Document::Record)
}

pub(crate) fn snapshot_value(contents: &str) -> Result<Value, String> {
    parse_saved_value(contents, Document::Snapshot)
}

#[derive(Clone, Copy)]
enum Document {
    Record,
    Labels,
    Snapshot,
}

// Python treats an empty frontmatter value as an empty mapping. A non-empty
// sequence must never be interpreted as a record with positional fields.
pub(crate) fn intake_header(contents: &str) -> Result<crate::Intake, String> {
    let value = saved_value(contents)?;
    match value {
        Value::Null | Value::Bool(false) => Ok(crate::Intake::default()),
        Value::Number(n) if n.as_f64() == Some(0.) => Ok(crate::Intake::default()),
        Value::String(s) if s.is_empty() => Ok(crate::Intake::default()),
        Value::Sequence(s) if s.is_empty() => Ok(crate::Intake::default()),
        _ => crate::Intake::deserialize(SavedValue(value)).map_err(|error| error.to_string()),
    }
}

fn parse_saved_value(contents: &str, document: Document) -> Result<Value, String> {
    let contents = saved_yaml(contents, document)?;
    let mut value: Value = yaml_serde::from_str(&contents).map_err(|error| error.to_string())?;
    value.apply_merge().map_err(|error| error.to_string())?;
    if matches!(document, Document::Record) && contents.contains("<<") && has_merge_value(&value) {
        return Err("a merge key cannot be used as a value".into());
    }
    Ok(value)
}

// Quoted literals remain tagged until deserialisation. The only plain
// merge scalars left after resolving mapping keys are invalid values.
fn has_merge_value(value: &Value) -> bool {
    match value {
        Value::String(s) => s == "<<",
        Value::Mapping(map) => map.values().any(has_merge_value),
        Value::Sequence(items) => items.iter().any(has_merge_value),
        _ => false,
    }
}

static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A([0-9]{4})-([0-9]{1,2})-([0-9]{1,2})(?:(?:[Tt]|[ \t]+)([0-9]{1,2}):([0-9]{2}):([0-9]{2})(?:\.[0-9]*)?(?:[ \t]*(?:Z|[-+]([0-9]{1,2})(?::([0-9]{2}))?))?)?\z")
        .expect("saved timestamp pattern")
});

fn yaml_timestamp(value: &str, explicit: bool) -> Result<bool, String> {
    let invalid = || "invalid YAML timestamp".into();
    let Some(parts) = TIMESTAMP.captures(value) else {
        return if explicit { Err(invalid()) } else { Ok(false) };
    };
    if !explicit && parts.get(4).is_none() && value.len() != 10 {
        return Ok(false);
    }
    let year: i16 = parts[1].parse().expect("four decimal digits");
    let number = |index| {
        parts.get(index).map_or(0_i32, |part| {
            part.as_str().parse::<i32>().expect("decimal digits")
        })
    };
    let part_i8 = |index| i8::try_from(number(index)).ok();
    let valid_date = year != 0
        && part_i8(2)
            .zip(part_i8(3))
            .is_some_and(|(m, d)| Date::new(year, m, d).is_ok());
    let valid_time = part_i8(4)
        .zip(part_i8(5))
        .zip(part_i8(6))
        .is_some_and(|((h, m), s)| Time::new(h, m, s, 0).is_ok());
    if !valid_date || !valid_time || number(7) * 60 + number(8) >= 24 * 60 {
        return Err(invalid());
    }
    Ok(true)
}

static EXPLICIT_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A(?:&[^\s,\[\]{}]+(?:[ \t\r\n]+|#[^\r\n]*)+)?(?<tag>![^ \t\r\n]+)")
        .expect("saved explicit tag pattern")
});

pub(crate) struct SavedValue(pub(crate) Value);

impl SavedValue {
    fn checked(self) -> Result<Value, yaml_serde::Error> {
        if matches!(&self.0, Value::Tagged(value) if value.tag == "ozfpa-timestamp") {
            return Err(de::Error::custom(
                "a YAML timestamp cannot be used as a record field",
            ));
        }
        match self.0 {
            Value::Tagged(tagged) if tagged.tag == "ozfpa-literal" => Ok(tagged.value),
            value => Ok(value),
        }
    }
}

impl<'de> de::IntoDeserializer<'de, yaml_serde::Error> for SavedValue {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self {
        self
    }
}

impl<'de> Deserializer<'de> for SavedValue {
    type Error = yaml_serde::Error;

    // Serde normally accepts a list in field order. Python requires names
    // even for records nested in lists, such as metrics and epoch checks.
    fn deserialize_struct<V: de::Visitor<'de>>(
        self,
        name: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        if !self.0.is_mapping() {
            return Err(de::Error::custom(format!("expected a mapping for {name}")));
        }
        self.deserialize_any(visitor)
    }

    fn deserialize_any<V: de::Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.checked()? {
            Value::Sequence(items) => {
                visitor.visit_seq(de::value::SeqDeserializer::new(items.into_iter().map(Self)))
            }
            Value::Mapping(fields) => visitor.visit_map(de::value::MapDeserializer::new(
                fields
                    .into_iter()
                    .map(|(key, value)| (Self(key), Self(value))),
            )),
            value => value.deserialize_any(visitor),
        }
    }

    fn deserialize_option<V: de::Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        if self.0.is_null() {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_enum<V: de::Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.checked()?.deserialize_enum(name, variants, visitor)
    }

    fn deserialize_newtype_struct<V: de::Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_ignored_any<V: de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_unit()
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map identifier
    }
}

fn standard_tag<'a>(event: &'a Event<'_>, line: usize) -> Result<Option<&'a str>, String> {
    let tag = match event {
        Event::Scalar(_, _, _, tag)
        | Event::MappingStart(_, tag)
        | Event::SequenceStart(_, tag) => tag.as_ref(),
        _ => None,
    };
    let standard = tag.and_then(|tag| match tag.handle.as_str() {
        "tag:yaml.org,2002:" => Some(tag.suffix.as_str()),
        "" => tag.suffix.strip_prefix("tag:yaml.org,2002:"),
        _ => None,
    });
    if let Some(tag) = tag
        && !(tag.handle == "!" && tag.suffix.is_empty()
            || matches!(
                standard,
                Some(
                    "str"
                        | "null"
                        | "bool"
                        | "int"
                        | "float"
                        | "timestamp"
                        | "seq"
                        | "map"
                        | "merge"
                        | "binary"
                        | "set"
                        | "pairs"
                        | "omap"
                )
            ))
    {
        return Err(format!("unsupported YAML tag at line {}", line));
    }
    Ok(standard)
}

// PyYAML reads 010 as eight and 0o10 as text. Keep the original spelling
// of plain strings, even when a newer YAML reader would parse them as numbers.
fn record_number(value: &str, explicit: bool) -> Result<Option<String>, String> {
    let body = value.strip_prefix(['+', '-']).unwrap_or(value);
    let sign = if value.starts_with('-') { "-" } else { "" };
    if let Some(digits) = body.strip_prefix('0')
        && !digits.is_empty()
        && digits.bytes().all(|b| matches!(b, b'0'..=b'7' | b'_'))
    {
        return Ok(Some(format!("{sign}0o0{}", digits.replace('_', ""))));
    }
    if body.contains(':') {
        return base_sixty(body, sign, explicit);
    }
    static SEPARATED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A(?:[-+]?(?:[1-9][0-9_]*|0x[0-9A-Fa-f_]+|0b[01_]+)|(?:[-+]?[0-9][0-9_]*\.[0-9_]*|\.[0-9][0-9_]*)(?:[eE][-+][0-9]+)?)\z")
            .expect("workspace numeric scalar")
    });
    Ok((value.contains('_') && SEPARATED.is_match(value)).then(|| value.replace('_', "")))
}

fn base_sixty(body: &str, sign: &str, explicit: bool) -> Result<Option<String>, String> {
    static SEXAGESIMAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A([0-9][0-9_]*(?::[0-5]?[0-9])+)(\.[0-9_]*)?\z")
            .expect("intake base 60 number")
    });
    // The implicit resolver limits each component to 59. An explicit type
    // invokes the Python constructor directly, which carries larger values.
    static EXPLICIT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A([0-9][0-9_]*(?::[0-9]+)+)(\.[0-9_]*)?\z")
            .expect("explicit intake base 60 number")
    });
    let pattern = if explicit { &EXPLICIT } else { &SEXAGESIMAL };
    let Some(parts) = pattern.captures(body) else {
        return Ok(None);
    };
    if body.starts_with('0') && parts.get(2).is_none() && !explicit {
        return Ok(None);
    }
    let whole = parts[1]
        .split(':')
        .try_fold(0_u128, |total, part| {
            total
                .checked_mul(60)?
                .checked_add(part.replace('_', "").parse().ok()?)
        })
        .ok_or("workspace number out of range")?;
    let fraction = parts
        .get(2)
        .map_or("", |digits| digits.as_str())
        .replace('_', "");
    Ok(Some(format!("{sign}{whole}{fraction}")))
}

fn implicit(value: &str, document: Document) -> Result<Option<Cow<'static, str>>, String> {
    let replacement = match value {
        "yes" | "Yes" | "YES" | "on" | "On" | "ON" => Cow::Borrowed("true"),
        "no" | "No" | "NO" | "off" | "Off" | "OFF" => Cow::Borrowed("false"),
        value if legacy_exponent_string(value) => Cow::Owned(yaml_label(value)),
        value if yaml_timestamp(value, false)? => {
            Cow::Owned(format!("!ozfpa-timestamp {}", yaml_label(value)))
        }
        _ if matches!(document, Document::Snapshot) => return Ok(None),
        _ if value
            .strip_prefix(['+', '-'])
            .unwrap_or(value)
            .starts_with("0o") =>
        {
            Cow::Owned(yaml_label(value))
        }
        _ if matches!(document, Document::Labels) => return Ok(None),
        _ => return Ok(record_number(value, false)?.map(Cow::Owned)),
    };
    Ok(Some(replacement))
}

fn saved_yaml(contents: &str, document: Document) -> Result<Cow<'_, str>, String> {
    let mut replacements = Vec::new();
    for event in Parser::new_from_str(contents) {
        let (event, span) = event.map_err(|error| error.to_string())?;
        let standard = standard_tag(&event, span.start.line())?;
        if matches!(document, Document::Snapshot)
            && let Some(tag @ ("binary" | "set" | "pairs" | "omap")) = standard
        {
            replacements.push((span, Target::Tag, Cow::Owned(format!("!ozfpa-{tag}"))));
            if tag == "binary"
                && let Event::Scalar(value, ScalarStyle::Plain, ..) = event
            {
                let quoted = Cow::Owned(yaml_label(&value));
                replacements.push((span, Target::Scalar(value), quoted));
            }
        } else if standard == Some("timestamp") {
            let Event::Scalar(value, ..) = event else {
                return Err("a YAML timestamp must be a scalar".into());
            };
            yaml_timestamp(&value, true)?;
            replacements.push((span, Target::Tag, Cow::Borrowed("!ozfpa-timestamp")));
        } else if let Some(edit) = scalar_edit(&event, span, standard, document)? {
            replacements.push(edit);
        }
    }
    apply_edits(contents, replacements)
}

fn explicit_number(standard: Option<&str>, value: &str) -> bool {
    standard == Some("int") || (standard == Some("float") && value.contains(':'))
}

fn scalar_edit<'a>(
    event: &Event<'a>,
    span: Span,
    standard: Option<&str>,
    document: Document,
) -> Result<Option<Edit<'a>>, String> {
    let Event::Scalar(value, style, _, tag) = event else {
        return Ok(None);
    };
    let plain = *style == ScalarStyle::Plain;
    if plain && tag.is_none() {
        return Ok(implicit(value, document)?
            .map(|replacement| (span, Target::Scalar(value.clone()), replacement)));
    }
    if matches!(document, Document::Snapshot) {
        return Ok(None);
    }
    if value == "<<" && (standard == Some("str") || tag.is_none()) {
        // Tag the literal itself so aliases cannot become merge keys.
        let target = if tag.is_some() {
            Target::Tag
        } else {
            Target::Prefix
        };
        return Ok(Some((span, target, Cow::Borrowed("!ozfpa-literal "))));
    }
    if explicit_number(standard, value)
        && let Some(replacement) = record_number(value, true)?
    {
        let target = if plain {
            Target::Scalar(value.clone())
        } else {
            Target::Styled
        };
        return Ok(Some((span, target, Cow::Owned(replacement))));
    }
    Ok(None)
}

enum Target<'a> {
    Scalar(Cow<'a, str>),
    Tag,
    Prefix,
    Styled,
}
impl Target<'_> {
    fn range(&self, raw: &str) -> Result<std::ops::Range<usize>, String> {
        let unreconciled = || String::from("could not resolve a YAML scalar");
        Ok(match self {
            Self::Scalar(value) => {
                raw.strip_suffix(value.as_ref())
                    .ok_or_else(unreconciled)?
                    .len()..raw.len()
            }
            Self::Tag => EXPLICIT_TAG
                .captures(raw)
                .and_then(|captures| captures.name("tag"))
                .ok_or_else(unreconciled)?
                .range(),
            Self::Prefix => 0..0,
            Self::Styled => {
                let tag = EXPLICIT_TAG.find(raw).ok_or_else(unreconciled)?;
                let offset = raw[tag.end()..]
                    .find(['\'', '"', '|', '>'])
                    .ok_or_else(unreconciled)?;
                tag.end() + offset..raw.len()
            }
        })
    }
}

type Edit<'a> = (Span, Target<'a>, Cow<'static, str>);

// Parser spans count characters. Visit them in source order so a single
// legacy scalar does not need a table of offsets for the entire document.
fn apply_edits<'a>(contents: &'a str, replacements: Vec<Edit<'_>>) -> Result<Cow<'a, str>, String> {
    if replacements.is_empty() {
        return Ok(Cow::Borrowed(contents));
    }
    let mut chars = contents.char_indices();
    let mut position = 0;
    let mut byte_at = |to: usize| {
        let skip = to.checked_sub(position)?;
        if skip > 0 {
            chars.nth(skip - 1)?;
            position = to;
        }
        Some(chars.offset())
    };
    let mut output = String::with_capacity(contents.len());
    let mut end = 0;
    // A binary tag and its payload share a span.
    for group in replacements.chunk_by(|a, b| a.0 == b.0) {
        let span = group[0].0;
        let unreconciled = || String::from("could not resolve a YAML scalar");
        let raw_start = byte_at(span.start.index()).ok_or_else(unreconciled)?;
        let token_end = byte_at(span.end.index()).ok_or_else(unreconciled)?;
        let raw = contents[raw_start..token_end].trim_end();
        for (_, value, replacement) in group {
            let changed = value.range(raw)?;
            output.push_str(
                contents
                    .get(end..raw_start + changed.start)
                    .ok_or_else(unreconciled)?,
            );
            output.push_str(replacement);
            end = raw_start + changed.end;
        }
    }
    output.push_str(&contents[end..]);
    Ok(Cow::Owned(output))
}

fn legacy_exponent_string(value: &str) -> bool {
    value
        .split_once(['e', 'E'])
        .is_some_and(|(mantissa, exponent)| {
            (!mantissa.contains('.') || !exponent.starts_with(['+', '-']))
                && numeric_string(value).is_some_and(|text| text.parse::<f64>().is_ok())
        })
}

#[cfg(test)]
#[path = "workspace_yaml_tests.rs"]
mod tests;
