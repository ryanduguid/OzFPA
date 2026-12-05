//! Read the workspace's correction, experiment and forecast histories.

use std::{borrow::Cow, collections::HashSet, fmt::Write as _, path::Path, sync::LazyLock};

use cap_std::fs::Dir;
use chrono::{NaiveDate, NaiveTime};
use indexmap::IndexMap;
use regex::Regex;
use saphyr_parser::{Event, Parser, ScalarStyle};
use serde::{Deserialize, Deserializer, Serialize, de};
use yaml_serde::Value;

use crate::{
    cash13_exports::{yaml_float, yaml_label},
    workspace_admin::print_error,
    workspace_storage as storage,
};

/// A human correction recorded as Markdown with YAML frontmatter.
#[derive(Debug, Deserialize)]
pub struct Correction {
    #[serde(skip)]
    pub slug: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub target: String,
    #[serde(default = "open_status")]
    pub status: String,
    pub date: String,
    #[serde(rename = "override")]
    pub change: Option<CorrectionOverride>,
    #[serde(skip)]
    pub notes: String,
}

/// A saved parameter override.
#[derive(Debug, Deserialize, Serialize)]
pub struct CorrectionOverride {
    pub path: String,
    #[serde(deserialize_with = "finite_float")]
    pub value: f64,
}

fn open_status() -> String {
    "open".into()
}

pub(crate) fn check_record_slug(slug: &str, kind: &str) -> Result<(), String> {
    if slug.trim_matches('.').is_empty() || slug.contains(['/', '\\', ':', '\0']) {
        return Err(format!("{kind} slug must be a non-empty filename stem"));
    }
    let prefix = slug
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_uppercase();
    if matches!(
        prefix.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || (prefix.starts_with("COM") || prefix.starts_with("LPT"))
        && prefix[3..].chars().count() == 1
        && "123456789¹²³".contains(&prefix[3..])
    {
        return Err(format!("{kind} slug uses a reserved Windows device name"));
    }
    Ok(())
}

impl Correction {
    pub const TYPES: &[&str] = &["parametric", "structural", "context"];
    pub const STATUSES: &[&str] = &["open", "applied", "superseded"];

    pub(crate) fn save(&self, memory: &Dir, path: &Path) -> Result<(), String> {
        self.validate_fields()?;
        let slug = &self.slug;
        check_record_slug(slug, "correction")?;
        storage::write_new(
            memory,
            path,
            &["corrections"],
            &format!("{slug}.md"),
            &self.markdown(),
        )
        .map_err(print_error)
    }

    fn validate_fields(&self) -> Result<(), String> {
        if !Self::TYPES.contains(&self.kind.as_str()) {
            return Err("invalid correction type".into());
        }
        if !Self::STATUSES.contains(&self.status.as_str()) {
            return Err("invalid correction status".into());
        }
        if self
            .change
            .as_ref()
            .is_some_and(|change| !change.value.is_finite())
        {
            return Err("override value must be finite".into());
        }
        Ok(())
    }

    fn markdown(&self) -> String {
        let mut text = format!(
            "---\ntype: {}\ntarget: {}\nstatus: {}\ndate: {}\n",
            self.kind,
            yaml_scalar(&self.target, 8, "  "),
            self.status,
            yaml_scalar(&self.date, 6, "  "),
        );
        if let Some(change) = &self.change {
            writeln!(
                text,
                "override:\n  path: {}\n  value: {}",
                yaml_scalar(&change.path, 8, "    "),
                yaml_float(change.value),
            )
            .expect("write to String");
        }
        writeln!(text, "---\n{}", self.notes).expect("write to String");
        text
    }

    fn from_record(name: &str, raw: &str) -> Result<Self, String> {
        let normal = universal_newlines(raw);
        let mut lines = normal.split('\n');
        if lines.next().is_none_or(|line| line.trim_end() != "---") {
            return Err("correction frontmatter is missing".into());
        }
        let mut header = String::new();
        let mut closed = false;
        for line in lines.by_ref() {
            if line.trim_end() == "---" {
                closed = true;
                break;
            }
            writeln!(header, "{line}").expect("write to String");
        }
        if !closed {
            return Err("missing closing frontmatter delimiter".into());
        }
        let mut correction: Self = saved_record(&header)?;
        correction.validate_fields()?;
        correction.slug = Path::new(name)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .expect("UTF-8 record name")
            .into();
        correction.notes = lines.collect::<Vec<_>>().join("\n").trim().into();
        Ok(correction)
    }
}

pub(crate) fn yaml_scalar(text: &str, column: usize, indent: &str) -> String {
    yaml_string(text, column, indent, true)
}

pub(crate) fn yaml_key(text: &str) -> String {
    yaml_string(text, 0, "", false)
}

fn yaml_string(text: &str, column: usize, indent: &str, wrap: bool) -> String {
    // The Python writer uses single quotes for printable strings that need
    // quoting and hexadecimal escapes for non-ASCII text.
    if text
        .bytes()
        .any(|byte| !matches!(byte, b' '..=b'~' | b'\n'))
        || text.contains(" \n")
        || text.contains("\n ")
    {
        return double_quoted_scalar(text, column, indent, wrap);
    }
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let legacy_integer = digits.starts_with(|c: char| c.is_ascii_digit())
        && digits.bytes().all(|c| c.is_ascii_digit() || c == b'_');
    let plain = !legacy_integer
        && !text.contains('\n')
        && !text.starts_with(['\'', '"'])
        && saved_record::<Value>(&format!("value: {text}"))
            .ok()
            .and_then(|record| {
                record
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .as_deref()
            == Some(text);
    fold_scalar(text, column, indent, !plain, wrap)
}

fn fold_scalar(text: &str, mut column: usize, indent: &str, quoted: bool, wrap: bool) -> String {
    let mut out = String::new();
    if quoted {
        out.push('\'');
        column += 1;
    }
    let mut chars = text.chars().peekable();
    let mut first = true;
    while let Some(ch) = chars.next() {
        match ch {
            '\n' => {
                // A quoted YAML line break folds to a space. The extra break
                // preserves every newline in the original run.
                out.push_str("\n\n");
                while chars.next_if_eq(&'\n').is_some() {
                    out.push('\n');
                }
                out.push_str(indent);
                column = indent.len();
            }
            ' ' => {
                let start = out.len();
                out.push(' ');
                while chars.next_if_eq(&' ').is_some() {
                    out.push(' ');
                }
                let spaces = out.len() - start;
                if wrap && !first && chars.peek().is_some() && spaces == 1 && column > 80 {
                    out.pop();
                    out.push('\n');
                    out.push_str(indent);
                    column = indent.len();
                } else {
                    column += spaces;
                }
            }
            ch => {
                out.push(ch);
                column += 1;
                if quoted && ch == '\'' {
                    out.push(ch);
                    column += 1;
                }
            }
        }
        first = false;
    }
    if quoted {
        out.push('\'');
    }
    out
}

fn double_quoted_scalar(text: &str, column: usize, indent: &str, wrap: bool) -> String {
    // Double-quoted continuations keep the newline out of the value and
    // escape any initial space after the continuation.
    let continuation = |out: &mut String, leading_space| {
        out.push_str("\\\n");
        out.push_str(indent);
        if leading_space {
            out.push('\\');
        }
        indent.len() + usize::from(leading_space)
    };
    let mut out = String::from("\"");
    let mut column = column + 1;
    let mut chars = text.chars().enumerate().peekable();
    let mut previous_escape = false;
    while let Some((index, ch)) = chars.next() {
        let interior = index != 0 && chars.peek().is_some();
        let escape = !matches!(ch, ' '..='~') || matches!(ch, '"' | '\\');
        if !escape {
            if wrap && interior && (ch == ' ' || previous_escape) && column > 80 {
                column = continuation(&mut out, ch == ' ');
            }
            out.push(ch);
            column += 1;
        } else {
            let start = out.len();
            match ch {
                '\0' => out.push_str("\\0"),
                '\x07' => out.push_str("\\a"),
                '\x0b' => out.push_str("\\v"),
                '\x1b' => out.push_str("\\e"),
                ch => {
                    let quoted = yaml_label(ch.encode_utf8(&mut [0; 4]));
                    out.push_str(&quoted[1..quoted.len() - 1]);
                }
            }
            column += out.len() - start;
            if wrap && interior && column > 81 {
                column = continuation(&mut out, chars.peek().is_some_and(|&(_, ch)| ch == ' '));
            }
        }
        previous_escape = escape;
    }
    out.push('"');
    out
}

/// An experiment and its recorded validation and decision.
#[derive(Debug, Deserialize)]
pub struct Experiment {
    pub slug: String,
    pub created: String,
    #[serde(default = "draft_status")]
    pub status: String,
    pub hypothesis: String,
    pub snapshot: Option<String>,
    #[serde(
        default,
        rename = "schema_version",
        deserialize_with = "schema_version"
    )]
    _schema_version: (),
    #[serde(default, rename = "cfo_question")]
    _cfo_question: String,
    #[serde(default, rename = "rationale")]
    _rationale: String,
    #[serde(default)]
    evidence: Vec<String>,
    #[serde(default, rename = "training_periods")]
    _training_periods: Vec<String>,
    #[serde(default, rename = "holdout_periods")]
    _holdout_periods: Vec<String>,
    #[serde(default)]
    files_changed: Vec<String>,
    #[serde(default, rename = "metrics_before")]
    _metrics_before: IndexMap<String, Finite>,
    #[serde(default, rename = "metrics_after")]
    _metrics_after: IndexMap<String, Finite>,
    #[serde(default)]
    checks: Vec<ExperimentCheck>,
    decision: Option<ExperimentDecision>,
}

fn draft_status() -> String {
    "draft".into()
}

/// The recorded result of one check and its supporting detail.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ExperimentCheck {
    pub name: String,
    pub result: CheckResult,
    #[serde(default)]
    pub details: String,
}

/// Outcome of a check in an experiment or research epoch.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckResult {
    Pass,
    Fail,
    NotRun,
}

#[derive(Debug, Deserialize)]
struct ExperimentDecision {
    outcome: String,
    #[serde(rename = "decided_by")]
    _decided_by: String,
    #[serde(rename = "decided_at")]
    _decided_at: String,
    #[serde(default, rename = "notes")]
    _notes: String,
}

impl Experiment {
    pub const STATUSES: &[&str] = &["draft", "proposed", "accepted", "rejected", "reverted"];

    fn validate(&self) -> Result<(), String> {
        let mut slug = self.slug.bytes();
        let lower_or_digit = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
        if !slug.next().is_some_and(lower_or_digit)
            || !slug.all(|b| lower_or_digit(b) || b"._-".contains(&b))
        {
            return Err("invalid experiment slug".into());
        }
        if !Self::STATUSES.contains(&self.status.as_str()) {
            return Err("invalid experiment status".into());
        }
        let mut names = HashSet::new();
        if !self.checks.iter().all(|check| names.insert(&check.name)) {
            return Err("check names must be unique".into());
        }
        if matches!(self.status.as_str(), "accepted" | "rejected" | "reverted") {
            let decision = self
                .decision
                .as_ref()
                .ok_or_else(|| format!("{} experiments require a decision", self.status))?;
            if decision.outcome != self.status {
                return Err("experiment status must match decision outcome".into());
            }
        } else if self.decision.is_some() {
            return Err("draft or proposed experiments cannot have a decision".into());
        }
        if self.status != "accepted" {
            return Ok(());
        }
        if self.evidence.is_empty() {
            return Err("accepted experiments require evidence".into());
        }
        if self.files_changed.is_empty() {
            return Err("accepted experiments require changed files".into());
        }
        if self.checks.is_empty() {
            return Err("accepted experiments require checks".into());
        }
        if self
            .checks
            .iter()
            .any(|check| check.result != CheckResult::Pass)
        {
            return Err("accepted experiments require all checks to pass".into());
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct Finite(#[serde(deserialize_with = "finite_float")] pub(crate) f64);

pub(crate) fn finite_float<'de, D: Deserializer<'de>>(input: D) -> Result<f64, D::Error> {
    let value = Value::deserialize(input)?;
    numeric_scalar(&value)
        .or_else(|| numeric_string(value.as_str()?)?.parse().ok())
        .filter(|value| value.is_finite())
        .ok_or_else(|| de::Error::custom("expected a finite number"))
}

pub(crate) fn numeric_scalar(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_bool().map(|flag| f64::from(u8::from(flag))))
}

fn numeric_string(text: &str) -> Option<Cow<'_, str>> {
    let text = text.trim();
    if text.starts_with('_') || text.ends_with('_') || text.contains("__") {
        return None;
    }
    Some(if text.contains('_') {
        Cow::Owned(text.replace('_', ""))
    } else {
        Cow::Borrowed(text)
    })
}

fn schema_version<'de, D: Deserializer<'de>>(input: D) -> Result<(), D::Error> {
    let value = Value::deserialize(input)?;
    let number = numeric_scalar(&value).is_some_and(|number| number.fract() == 0.);
    let text = value.as_str().and_then(numeric_string).is_some_and(|text| {
        let digits = text.strip_prefix(['+', '-']).unwrap_or(&text);
        let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        !whole.is_empty()
            && whole.bytes().all(|digit| digit.is_ascii_digit())
            && fraction.bytes().all(|digit| digit == b'0')
    });
    if number || text {
        Ok(())
    } else {
        Err(de::Error::custom("expected an integer schema version"))
    }
}

fn actual_signs<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<Option<IndexMap<String, i8>>, D::Error> {
    Option::<IndexMap<String, Value>>::deserialize(input)?
        .map(|signs| {
            signs
                .into_iter()
                .map(|(line, sign)| {
                    let sign = match numeric_scalar(&sign) {
                        Some(1.) => 1,
                        Some(-1.) => -1,
                        _ => return Err(de::Error::custom("actual signs must be -1 or 1")),
                    };
                    Ok((line, sign))
                })
                .collect()
        })
        .transpose()
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct SavedScore {
    pub(crate) fitness: Finite,
    pub(crate) per_line: IndexMap<String, Finite>,
    pub(crate) weights: IndexMap<String, Finite>,
    #[serde(default, deserialize_with = "actual_signs")]
    pub(crate) actual_signs: Option<IndexMap<String, i8>>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct SavedSnapshot {
    pub(crate) label: String,
    pub(crate) created: String,
    #[serde(rename = "assumptions")]
    _assumptions: IndexMap<String, de::IgnoredAny>,
    pub(crate) predicted: IndexMap<String, Finite>,
    pub(crate) score: Option<SavedScore>,
}

impl SavedSnapshot {
    pub(crate) fn from_saved_value(value: Value) -> Result<Self, String> {
        Self::deserialize(SavedValue(value)).map_err(|error| error.to_string())
    }
}

/// The counts for a successfully generated workspace scorecard.
#[derive(Debug, Serialize)]
pub struct Scorecard {
    pub snapshot_count: usize,
    pub scored_count: usize,
    pub unscored_count: usize,
}

pub(crate) fn scorecard(memory: &Dir, path: &Path) -> Result<Scorecard, (&'static str, String)> {
    let mut text = String::from(
        "# Forecast Scorecard\n\n| Period | Fitness (lower=better) | Per-line error |\n|---|--:|---|\n",
    );
    let (snapshots, errors) = snapshots(memory).map_err(|error| ("invalid_snapshot", error))?;
    if !errors.is_empty() {
        return Err(("invalid_snapshot", errors.join("; ")));
    }
    let snapshot_count = snapshots.len();
    let mut scored_count = 0;
    for SavedSnapshot { label, score, .. } in snapshots {
        let Some(score) = score else { continue };
        let errors = score
            .per_line
            .iter()
            .map(|(name, error)| format!("{name} {:+.1}%", error.0 * 100.))
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(text, "| {label} | {:.4} | {errors} |", score.fitness.0).expect("write to String");
        scored_count += 1;
    }
    storage::write(memory, path, &[], "scorecard.md", &text, true)
        .map_err(|error| ("render_failed", print_error(error)))?;
    Ok(Scorecard {
        snapshot_count,
        scored_count,
        unscored_count: snapshot_count - scored_count,
    })
}

fn snapshots(memory: &Dir) -> Result<(Vec<SavedSnapshot>, Vec<String>), String> {
    let mut snapshots = Vec::new();
    let mut errors = Vec::new();
    for (name, contents) in read_records(memory, "forecasts", ".yaml")? {
        match contents.and_then(|contents| saved_record(&contents)) {
            Ok(snapshot) => snapshots.push(snapshot),
            Err(error) => errors.push(format!("{name}: {error}")),
        }
    }
    Ok((snapshots, errors))
}

pub(crate) fn snapshot_check(memory: &Dir) -> Result<String, String> {
    let (snapshots, errors) = snapshots(memory)?;
    if errors.is_empty() {
        Ok(format!("{} snapshots", snapshots.len()))
    } else {
        Err(format!(
            "{} ok; errors: {}",
            snapshots.len(),
            errors.join("; ")
        ))
    }
}

/// Parse a workspace record with the scalar rules used by existing Python workspaces.
///
/// # Errors
///
/// Returns an error when the YAML or requested record schema is invalid.
pub fn saved_record<T: de::DeserializeOwned>(contents: &str) -> Result<T, String> {
    T::deserialize(SavedValue(saved_value(contents)?)).map_err(|error| error.to_string())
}

pub(crate) fn saved_value(contents: &str) -> Result<Value, String> {
    parse_saved_value(contents, false)
}

pub(crate) fn snapshot_value(contents: &str) -> Result<Value, String> {
    parse_saved_value(contents, true)
}

fn parse_saved_value(contents: &str, preserve_metadata: bool) -> Result<Value, String> {
    let contents = saved_yaml(contents, preserve_metadata)?;
    let mut value: Value = yaml_serde::from_str(&contents).map_err(|error| error.to_string())?;
    value.apply_merge().map_err(|error| error.to_string())?;
    Ok(value)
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
    let year = parts[1].parse().expect("four decimal digits");
    let number = |index| {
        parts.get(index).map_or(0, |part| {
            part.as_str().parse::<u32>().expect("decimal digits")
        })
    };
    if year == 0
        || NaiveDate::from_ymd_opt(year, number(2), number(3)).is_none()
        || NaiveTime::from_hms_opt(number(4), number(5), number(6)).is_none()
        || number(7) * 60 + number(8) >= 24 * 60
    {
        return Err(invalid());
    }
    Ok(true)
}

static EXPLICIT_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A(?:&[^\s,\[\]{}]+(?:[ \t\r\n]+|#[^\r\n]*)+)?(?<tag>![^ \t\r\n]+)")
        .expect("saved explicit tag pattern")
});

struct SavedValue(Value);

impl SavedValue {
    fn checked(self) -> Result<Value, yaml_serde::Error> {
        if matches!(&self.0, Value::Tagged(value) if value.tag == "ozfpa-timestamp") {
            return Err(de::Error::custom(
                "a YAML timestamp cannot be used as a record field",
            ));
        }
        Ok(self.0)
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
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct identifier
    }
}

fn saved_yaml(contents: &str, preserve_metadata: bool) -> Result<Cow<'_, str>, String> {
    // Saved records use PyYAML's rules for flags, exponents and timestamps.
    // Keep quoted fields and aliases intact. Parser marks count characters.
    let mut replacements = Vec::new();
    for event in Parser::new_from_str(contents) {
        let (event, span) = event.map_err(|error| error.to_string())?;
        let tag = match &event {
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
            return Err(format!(
                "unsupported YAML tag at line {}",
                span.start.line()
            ));
        }
        if preserve_metadata && let Some(tag @ ("binary" | "set" | "pairs" | "omap")) = standard {
            replacements.push((span, None, Cow::Owned(format!("!ozfpa-{tag}"))));
            if tag == "binary"
                && let Event::Scalar(value, ScalarStyle::Plain, ..) = event
            {
                let quoted = Cow::Owned(yaml_label(&value));
                replacements.push((span, Some(value), quoted));
            }
        } else if standard == Some("timestamp") {
            let Event::Scalar(value, ..) = event else {
                return Err("a YAML timestamp must be a scalar".into());
            };
            yaml_timestamp(&value, true)?;
            replacements.push((span, None, Cow::Borrowed("!ozfpa-timestamp")));
        } else if let Event::Scalar(value, ScalarStyle::Plain, _, None) = event {
            let replacement = match value.as_ref() {
                "yes" | "Yes" | "YES" | "on" | "On" | "ON" => Cow::Borrowed("true"),
                "no" | "No" | "NO" | "off" | "Off" | "OFF" => Cow::Borrowed("false"),
                value if legacy_exponent_string(value) => Cow::Owned(yaml_label(value)),
                value if yaml_timestamp(value, false)? => {
                    Cow::Owned(format!("!ozfpa-timestamp {}", yaml_label(value)))
                }
                _ => continue,
            };
            replacements.push((span, Some(value), replacement));
        }
    }
    if replacements.is_empty() {
        return Ok(Cow::Borrowed(contents));
    }
    let offsets: Vec<_> = contents
        .char_indices()
        .map(|(index, _)| index)
        .chain([contents.len()])
        .collect();
    let mut output = String::with_capacity(contents.len());
    let mut end = 0;
    for (span, value, replacement) in replacements {
        let unreconciled = || String::from("could not resolve a YAML scalar");
        let raw_start = *offsets.get(span.start.index()).ok_or_else(unreconciled)?;
        let token_end = *offsets.get(span.end.index()).ok_or_else(unreconciled)?;
        let raw = contents
            .get(raw_start..token_end)
            .ok_or_else(unreconciled)?
            .trim_end();
        let changed = if let Some(value) = value {
            raw.strip_suffix(value.as_ref())
                .ok_or_else(unreconciled)?
                .len()..raw.len()
        } else {
            EXPLICIT_TAG
                .captures(raw)
                .and_then(|captures| captures.name("tag"))
                .ok_or_else(unreconciled)?
                .range()
        };
        output.push_str(
            contents
                .get(end..raw_start + changed.start)
                .ok_or_else(unreconciled)?,
        );
        output.push_str(&replacement);
        end = raw_start + changed.end;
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

pub(crate) fn universal_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub(crate) fn corrections(memory: &Dir) -> Result<Vec<Correction>, String> {
    read_records(memory, "corrections", ".md")?
        .into_iter()
        .map(|(name, contents)| {
            Correction::from_record(&name, &contents?).map_err(|error| format!("{name}: {error}"))
        })
        .collect()
}

pub(crate) fn experiments(memory: &Dir) -> Result<Vec<Experiment>, String> {
    read_records(memory, "experiments", ".experiment.yaml")?
        .into_iter()
        .map(|(name, contents)| {
            let experiment: Experiment =
                saved_record(&contents?).map_err(|error| format!("{name}: {error}"))?;
            experiment
                .validate()
                .map_err(|error| format!("{name}: {error}"))?;
            Ok(experiment)
        })
        .collect()
}

type Records = Vec<(String, Result<String, String>)>;

pub(crate) fn read_records(memory: &Dir, folder: &str, suffix: &str) -> Result<Records, String> {
    let Some(directory) = storage::existing_folder(memory, &[folder]).map_err(print_error)? else {
        return Ok(Vec::new());
    };
    Ok(record_names(&directory, suffix)?
        .into_iter()
        .map(|name| {
            let result = read_record(&directory, &name);
            (name, result)
        })
        .collect())
}

pub(crate) fn read_record(directory: &Dir, name: &str) -> Result<String, String> {
    storage::read(directory, &[], name)
        .map_err(print_error)?
        .ok_or_else(|| format!("record not found: {name}"))
}

pub(crate) fn record_names(directory: &Dir, suffix: &str) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for entry in directory.entries().map_err(print_error)? {
        let name = entry.map_err(print_error)?.file_name();
        let bytes = name.as_encoded_bytes();
        let suffix = suffix.as_bytes();
        if bytes
            .get(bytes.len().saturating_sub(suffix.len())..)
            .is_some_and(|end| {
                if cfg!(windows) {
                    end.eq_ignore_ascii_case(suffix)
                } else {
                    end == suffix
                }
            })
        {
            names.push(
                name.into_string()
                    .map_err(|_| "workspace record filename is not UTF-8")?,
            );
        }
    }
    if cfg!(windows) {
        names.sort_by_cached_key(|name| name.to_lowercase());
    } else {
        names.sort();
    }
    Ok(names)
}
