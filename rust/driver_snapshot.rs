//! Driver series snapshots in the JSON spelling of `pyfpa/au/drivers.py`.

use std::{
    fmt,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use chrono::{Datelike, NaiveDate};
use indexmap::IndexMap;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, DeserializeOwned, IntoDeserializer, MapAccess, SeqAccess, Visitor},
};
use serde_json::{
    Serializer,
    ser::{Formatter, PrettyFormatter},
    value::RawValue,
};

use crate::{
    drivers::{DriverSeries, SkipReason, calendar_day},
    python_text::float_text,
    xero_csv::{file_error, quoted},
};

impl DriverSeries {
    /// Save the series as `{source}_{name}_{retrieved}.json` in `directory`,
    /// creating the directory if needed. The bytes are those of Python's
    /// `json.dumps(..., indent=2)`: ASCII only, with Python's float spelling.
    /// An existing file is never replaced: the name gains `_1`, `_2` and so on.
    /// Before creating anything, refuses a `source` or `name` that is empty or
    /// holds anything but ASCII letters, digits, '_' and '-', a `retrieved`
    /// year outside 1 to 9999 and any non-finite value. Returns the path written.
    pub fn save_snapshot(&self, directory: &Path) -> Result<PathBuf, String> {
        self.check_snapshot()?;
        let mut bytes = Vec::new();
        let mut json = Serializer::with_formatter(&mut bytes, Python(PrettyFormatter::new()));
        self.serialize(&mut json)
            .expect("string keys, strings, dates and floats serialise into a Vec without error");
        fs::create_dir_all(directory).map_err(|error| file_error(directory, error))?;
        let base = format!("{}_{}_{}", self.source, self.name, self.retrieved);
        let mut path = directory.join(format!("{base}.json"));
        let mut counter = 0;
        loop {
            let written = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .and_then(|mut file| file.write_all(&bytes));
            match written {
                Ok(()) => return Ok(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    counter += 1;
                    path = directory.join(format!("{base}_{counter}.json"));
                }
                Err(error) => return Err(file_error(&path, error)),
            }
        }
    }

    /// Read a UTF-8 JSON snapshot. `name`, `source`, `source_url`, `series_id`
    /// and `retrieved` are required, and `retrieved` must be a calendar date
    /// spelt `YYYY-MM-DD` in years 1 to 9999. Unknown keys are ignored, but
    /// lone surrogates, `NaN`, numbers outside f64 and more than 127 nested
    /// containers are refused anywhere in the file, as is an object whose first
    /// key is serde_json's private raw-value marker.
    /// The snapshot and each skipped observation must be JSON objects.
    /// Refuses `data` values that are not finite JSON numbers, including
    /// numeric strings, booleans and null.
    pub fn load_snapshot(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path).map_err(|error| file_error(path, error))?;
        serde_json::from_str::<&RawValue>(&text)
            .map_err(|error| error.to_string())
            .and_then(|raw| check_json(raw.get(), 0))
            .and_then(|()| object(&text))
            .map_err(|error| format!("{}: {error}", path.display()))
    }

    fn check_snapshot(&self) -> Result<(), String> {
        for (field, text) in [("source", &self.source), ("name", &self.name)] {
            let usable = !text.is_empty()
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
            if !usable {
                return Err(format!(
                    "snapshot {field} {} must use only ASCII letters, digits, '_' and '-'",
                    quoted(text)
                ));
            }
        }
        if !(1..=9999).contains(&self.retrieved.year()) {
            return Err("snapshot retrieved year must be 1 to 9999".into());
        }
        match self.data.iter().find(|(_, value)| !value.is_finite()) {
            Some((period, value)) => {
                Err(format!("snapshot value {value} for {period} is not finite"))
            }
            None => Ok(()),
        }
    }
}

// A derived struct also reads a positional JSON array, which Python refuses.
fn object<T: DeserializeOwned>(text: &str) -> Result<T, String> {
    if !text.trim_start().starts_with('{') {
        return Err("expected a JSON object".into());
    }
    serde_json::from_str(text).map_err(|error| error.to_string())
}

pub(crate) fn objects<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    input: D,
) -> Result<Vec<T>, D::Error> {
    Vec::<Box<RawValue>>::deserialize(input)?
        .iter()
        .map(|raw| object(raw.get()).map_err(de::Error::custom))
        .collect()
}

/// serde_json skips values under unknown keys unchecked, and its own float
/// parser (without `float_roundtrip`) overflows near `f64::MAX`. This applies
/// its string, literal and depth checks to every value and reads each number
/// from its token, as `exact_floats` does.
fn check_json(text: &str, depth: usize) -> Result<(), String> {
    let json_error = |error: serde_json::Error| error.to_string();
    match text.as_bytes().first() {
        Some(b'[' | b'{') if depth >= 127 => Err("recursion limit exceeded".into()),
        Some(b'[' | b'{') => serde_json::Deserializer::from_str(text)
            .deserialize_any(Nested(depth + 1))
            .map_err(json_error),
        Some(b'"') => serde_json::from_str::<String>(text)
            .map(drop)
            .map_err(json_error),
        Some(b'-' | b'0'..=b'9') if !text.parse::<f64>().is_ok_and(f64::is_finite) => {
            Err(format!("number {text} is outside f64"))
        }
        _ => Ok(()),
    }
}

/// The values of one JSON array or object, `.0` containers deep.
struct Nested(usize);

impl<'de> Visitor<'de> for Nested {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a JSON array or object")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while let Some(raw) = seq.next_element::<&RawValue>()? {
            check_json(raw.get(), self.0).map_err(de::Error::custom)?;
        }
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some((_, raw)) = map.next_entry::<String, &RawValue>()? {
            check_json(raw.get(), self.0).map_err(de::Error::custom)?;
        }
        Ok(())
    }
}

// A derived unit enum also reads a single-key object, which Python refuses.
pub(crate) fn skip_reason<'de, D: Deserializer<'de>>(input: D) -> Result<SkipReason, D::Error> {
    SkipReason::deserialize(String::deserialize(input)?.into_deserializer())
}

pub(crate) fn retrieved_date<'de, D: Deserializer<'de>>(input: D) -> Result<NaiveDate, D::Error> {
    let text = String::deserialize(input)?;
    let day = if text.len() == 10 {
        calendar_day(&text).flatten()
    } else {
        None
    };
    day.ok_or_else(|| {
        de::Error::custom(format!(
            "retrieved must be a YYYY-MM-DD date, not {}",
            quoted(&text)
        ))
    })
}

/// Parse each value from its JSON text, as Python does, so no value depends
/// on serde_json's float features.
pub(crate) fn exact_floats<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<IndexMap<String, f64>, D::Error> {
    let raw = IndexMap::<String, Box<RawValue>>::deserialize(input)?;
    raw.into_iter()
        .map(|(period, value)| {
            let text = value.get();
            let number = text.starts_with(|ch: char| ch == '-' || ch.is_ascii_digit());
            match text.parse::<f64>() {
                // json.loads reads `-0` as the integer 0, which becomes 0.0.
                Ok(value) if number && value == 0.0 && !text.contains(['.', 'e', 'E']) => {
                    Ok((period, 0.0))
                }
                Ok(value) if number && value.is_finite() => Ok((period, value)),
                _ => Err(de::Error::custom(format!(
                    "data value for {} must be a finite number, not {text}",
                    quoted(&period)
                ))),
            }
        })
        .collect()
}

/// CPython's `json.dumps(..., indent=2)` spelling: `repr` floats and every
/// character outside printable ASCII escaped as UTF-16 `\uXXXX`.
struct Python(PrettyFormatter<'static>);

impl Formatter for Python {
    fn write_f64<W: ?Sized + Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        writer.write_all(float_text(value).as_bytes())
    }

    fn write_string_fragment<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        for ch in fragment.chars() {
            if (' '..='~').contains(&ch) {
                writer.write_all(&[ch as u8])?;
            } else {
                for unit in ch.encode_utf16(&mut [0; 2]) {
                    write!(writer, "\\u{unit:04x}")?;
                }
            }
        }
        Ok(())
    }

    fn begin_array<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.0.begin_array(writer)
    }

    fn end_array<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.0.end_array(writer)
    }

    fn begin_array_value<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        self.0.begin_array_value(writer, first)
    }

    fn end_array_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.0.end_array_value(writer)
    }

    fn begin_object<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.0.begin_object(writer)
    }

    fn end_object<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.0.end_object(writer)
    }

    fn begin_object_key<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        self.0.begin_object_key(writer, first)
    }

    fn begin_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.0.begin_object_value(writer)
    }

    fn end_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.0.end_object_value(writer)
    }
}

#[test]
fn nested_visitor_names_what_it_expects() {
    let error = Nested(0).visit_bool::<serde_json::Error>(true);
    let message = error.unwrap_err().to_string();
    assert!(message.ends_with("a JSON array or object"), "{message}");
}
