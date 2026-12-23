//! Convert spreadsheet cells and infer the comparison rules for one column.

use std::borrow::Cow;

use calamine::Data;

use crate::python_text::float_text;

const MISSING_TEXT: &[&str] = &[
    "", "#N/A", "#N/A N/A", "#NA", "-1.#IND", "-1.#QNAN", "-NaN", "-nan", "1.#IND", "1.#QNAN",
    "<NA>", "N/A", "NA", "NULL", "NaN", "None", "n/a", "nan", "null",
];

#[derive(Debug)]
pub(super) enum Cell<'a> {
    Empty,
    Text(Cow<'a, str>),
    Integer(i64),
    Float(f64),
    Bool(bool),
    Temporal(TemporalKind, String),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum TemporalKind {
    Date,
    DateTime,
    Time,
    Duration,
}

pub(crate) fn excel_label(data: &Data) -> String {
    match data {
        Data::Error(error) => error.to_string(),
        _ => excel_cell(data).header(),
    }
}

pub(super) fn excel_cell(data: &Data) -> Cell<'_> {
    match data {
        Data::Empty => Cell::Empty,
        // Errors remain missing even in a column that retains literal text.
        Data::Error(_) => Cell::Float(f64::NAN),
        Data::String(text) => Cell::Text(Cow::Borrowed(text)),
        Data::Int(value) => Cell::Integer(*value),
        Data::Float(value) => Cell::Float(*value),
        Data::Bool(value) => Cell::Bool(*value),
        Data::DateTime(value) if value.is_duration() => duration_millis(value.as_f64())
            .map_or(Cell::Empty, |millis| {
                Cell::Temporal(TemporalKind::Duration, duration_label(millis))
            }),
        Data::DateTime(value) => excel_datetime_label(value)
            .map_or(Cell::Empty, |(kind, text)| Cell::Temporal(kind, text)),
        Data::DateTimeIso(text) => {
            if text.contains(['T', ' ']) {
                Cell::Temporal(TemporalKind::DateTime, text.replacen('T', " ", 1))
            } else if text.contains(':') {
                Cell::Temporal(TemporalKind::Time, text.clone())
            } else {
                Cell::Temporal(TemporalKind::Date, text.clone())
            }
        }
        Data::DurationIso(text) => Cell::Temporal(TemporalKind::Duration, text.clone()),
    }
}

fn duration_millis(raw: f64) -> Option<i64> {
    if !raw.is_finite() {
        return None;
    }
    let scaled = (raw * 86_400_000.0).round();
    (scaled >= i64::MIN as f64 && scaled < 9_223_372_036_854_775_808.0).then_some(scaled as i64)
}

fn excel_datetime_label(value: &calamine::ExcelDateTime) -> Option<(TemporalKind, String)> {
    use std::fmt::Write;

    let raw = value.as_f64();
    if !(0.0..2_958_466.0).contains(&raw) {
        return None;
    }
    let (year, month, day, hour, minute, second, milli) = value.to_ymd_hms_milli();
    // Map Excel's fictitious 29 February 1900 serial to 28 February to match calamine's prior serial conversion.
    let (month, day) = if (year, month, day) == (1900, 2, 29) {
        (2, 28)
    } else {
        (month, day)
    };
    let (kind, mut text) = if (0.0..1.0).contains(&raw) {
        (
            TemporalKind::Time,
            format!("{hour:02}:{minute:02}:{second:02}"),
        )
    } else {
        (
            TemporalKind::DateTime,
            format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}"),
        )
    };
    if milli != 0 {
        write!(text, ".{:06}", u32::from(milli) * 1_000).expect("writing to String");
    }
    Some((kind, text))
}

fn duration_label(millis: i64) -> String {
    use std::fmt::Write;

    let days = millis.div_euclid(86_400_000);
    let rest = millis.rem_euclid(86_400_000);
    let mut label = if days == 0 {
        String::new()
    } else {
        let unit = if days == 1 || days == -1 {
            "day"
        } else {
            "days"
        };
        format!("{days} {unit}, ")
    };
    write!(
        label,
        "{}:{:02}:{:02}",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1_000 % 60
    )
    .expect("writing to String");
    if rest % 1_000 != 0 {
        write!(label, ".{:06}", rest % 1_000 * 1_000).expect("writing to String");
    }
    label
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) enum Key<'a> {
    Missing,
    Number(i128),
    LargeInteger(bool, &'a str),
    Float(u64),
    Text(&'a str),
    Temporal(TemporalKind, &'a str),
}

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Integer,
    Float,
    Bool,
    Object,
    Verbatim,
}

fn number_key(value: f64) -> Key<'static> {
    if value.is_nan() {
        return Key::Missing;
    }
    let integer = value as i128;
    if (i128::MIN as f64..i128::MAX as f64).contains(&value) && integer as f64 == value {
        return Key::Number(integer);
    }
    Key::Float(value.to_bits())
}

fn text_integer(text: &str) -> Option<Key<'_>> {
    let text = text.trim_ascii();
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(text.parse::<i128>().map_or_else(
        |_| Key::LargeInteger(text.starts_with('-'), digits.trim_start_matches('0')),
        Key::Number,
    ))
}

impl Cell<'_> {
    pub(super) fn missing(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::Text(text) => MISSING_TEXT.contains(&text.as_ref()),
            Self::Float(value) => value.is_nan(),
            _ => false,
        }
    }

    fn integer(&self) -> Option<Key<'_>> {
        match self {
            Self::Integer(value) => Some(Key::Number(i128::from(*value))),
            Self::Bool(value) => Some(Key::Number(i128::from(*value))),
            Self::Float(value) => match number_key(*value) {
                key @ Key::Number(_) => Some(key),
                _ => None,
            },
            Self::Text(text) => text_integer(text),
            _ => None,
        }
    }

    fn number(&self) -> Option<f64> {
        match self {
            Self::Integer(value) => Some(*value as f64),
            Self::Bool(value) => Some(f64::from(*value)),
            Self::Float(value) => Some(*value),
            Self::Text(text) => text
                .trim_ascii()
                .parse::<f64>()
                .ok()
                .filter(|value| !value.is_nan()),
            _ => None,
        }
    }

    fn boolean(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            Self::Text(text) if text.eq_ignore_ascii_case("true") => Some(true),
            Self::Text(text) if text.eq_ignore_ascii_case("false") => Some(false),
            _ => None,
        }
    }

    pub(super) fn raw_key(&self) -> Key<'_> {
        match self {
            Self::Empty => Key::Missing,
            Self::Text(text) => Key::Text(text),
            Self::Temporal(kind, text) => Key::Temporal(*kind, text),
            Self::Integer(value) => Key::Number(i128::from(*value)),
            Self::Float(value) => number_key(*value),
            Self::Bool(value) => Key::Number(i128::from(*value)),
        }
    }

    pub(super) fn key(&self, kind: Kind) -> Key<'_> {
        if matches!(kind, Kind::Verbatim) {
            return match self {
                Self::Empty => Key::Text(""),
                _ => self.raw_key(),
            };
        }
        if self.missing() {
            return Key::Missing;
        }
        match kind {
            Kind::Integer => self.integer().unwrap_or_else(|| self.raw_key()),
            Kind::Float => number_key(self.number().expect("inferred numeric column")),
            Kind::Bool => Key::Number(i128::from(self.boolean().expect("inferred boolean column"))),
            Kind::Object | Kind::Verbatim => self.raw_key(),
        }
    }

    pub(super) fn header(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Text(text) => text.to_string(),
            Self::Temporal(_, text) => text.clone(),
            Self::Integer(value) => value.to_string(),
            Self::Float(value) => match number_key(*value) {
                Key::Number(int) => int.to_string(),
                Key::Missing => "nan".to_owned(),
                _ if value.is_infinite() => value.to_string(),
                _ => float_text(*value),
            },
            Self::Bool(true) => "True".into(),
            Self::Bool(false) => "False".into(),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Source {
    Delimited,
    Excel,
}

#[derive(Default)]
struct IntegerRange {
    unsigned: bool,
    negative: bool,
    large_positive: bool,
    large_negative: bool,
}

impl IntegerRange {
    fn record(&mut self, key: Key<'_>) {
        match key {
            Key::Number(value) if value > i128::from(u64::MAX) => self.large_positive = true,
            Key::Number(value) if value > i128::from(i64::MAX) => self.unsigned = true,
            Key::Number(value) if value < i128::from(i64::MIN) => self.large_negative = true,
            Key::Number(value) if value < 0 => self.negative = true,
            Key::LargeInteger(true, _) => self.large_negative = true,
            Key::LargeInteger(false, _) => self.large_positive = true,
            _ => {}
        }
    }

    fn mixed_unsigned(&self, missing: bool, native_bool: bool) -> bool {
        self.unsigned && (self.negative || missing || native_bool)
    }

    fn numeric_kind(
        &self,
        source: Source,
        integer: bool,
        missing: bool,
        native_bool: bool,
    ) -> Kind {
        let mixed_unsigned = self.mixed_unsigned(missing, native_bool);
        // The text parser retains integers outside the 64-bit range. In
        // Excel a fractional or missing value can instead force floats.
        match source {
            Source::Delimited if integer && (self.large_negative || self.large_positive) => {
                Kind::Integer
            }
            Source::Delimited if self.large_positive || (integer && mixed_unsigned) => {
                Kind::Verbatim
            }
            Source::Excel if mixed_unsigned => Kind::Verbatim,
            _ if integer && !missing => Kind::Integer,
            _ => Kind::Float,
        }
    }
}

fn boolean_column(cells: &[Cell<'_>], source: Source, leading: bool) -> bool {
    if source == Source::Delimited {
        return cells
            .iter()
            .all(|cell| cell.missing() || cell.boolean().is_some());
    }
    // Excel's object reader tries text flags only if the column does not
    // start with an Excel boolean. Its text tokens are case sensitive.
    if !leading && matches!(cells.first(), Some(Cell::Bool(_))) {
        return false;
    }
    cells.iter().all(|cell| match cell {
        Cell::Bool(_) => true,
        Cell::Text(s)
            if matches!(
                s.as_ref(),
                "true" | "True" | "TRUE" | "false" | "False" | "FALSE"
            ) =>
        {
            true
        }
        _ => cell.missing(),
    })
}

pub(super) fn infer(cells: &[Cell<'_>], leading: bool, source: Source) -> Kind {
    let mut range = IntegerRange::default();
    let mut missing = leading;
    let mut integer = true;
    let mut native_bool = false;
    for cell in cells {
        if cell.missing() {
            missing = true;
            continue;
        }
        native_bool |= matches!(cell, Cell::Bool(_));
        if (integer || source == Source::Excel)
            && let Some(key) = cell.integer()
        {
            range.record(key);
            continue;
        }
        integer = false;
        if cell.number().is_none() {
            if source == Source::Delimited && range.large_positive {
                return Kind::Verbatim;
            }
            return if boolean_column(cells, source, leading) {
                Kind::Bool
            } else {
                Kind::Object
            };
        }
    }
    range.numeric_kind(source, integer, missing, native_bool)
}
