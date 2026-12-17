//! Read the workspace's correction, experiment and forecast histories.

use std::{collections::HashSet, fmt::Write as _, path::Path};

use cap_std::fs::Dir;
use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize, de};
use yaml_serde::Value;

use crate::{
    cash13_exports::yaml_float,
    workspace_admin::print_error,
    workspace_storage::{self as storage, read_records},
    workspace_yaml::{SavedValue, labelled_record, numeric_string},
};

pub(crate) use crate::workspace_storage::{read_record, record_names};
pub use crate::workspace_yaml::saved_record;
pub(crate) use crate::workspace_yaml::{numeric_scalar, saved_value, snapshot_value};
pub(crate) use crate::workspace_yaml_text::{yaml_key, yaml_scalar};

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
    if windows_device_name(slug.as_bytes()) {
        return Err(format!("{kind} slug uses a reserved Windows device name"));
    }
    Ok(())
}

pub(crate) fn windows_device_name(name: &[u8]) -> bool {
    let stem = name.split(|&b| b == b'.').next().unwrap_or_default();
    let Ok(stem) = str::from_utf8(stem) else {
        return false;
    };
    let stem = stem.trim_end_matches(' ');
    if stem.len() > 7 && stem.is_ascii() {
        return false;
    }
    let prefix = stem.to_uppercase();
    matches!(
        prefix.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || (prefix.starts_with("COM") || prefix.starts_with("LPT"))
        && prefix[3..].chars().count() == 1
        && "123456789¹²³".contains(&prefix[3..])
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
        let mut correction: Self = labelled_record(&header)?;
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

/// An experiment and its recorded validation and decision.
#[derive(Debug, Deserialize, Serialize)]
pub struct Experiment {
    pub slug: String,
    pub created: String,
    #[serde(default = "draft_status")]
    pub status: String,
    pub hypothesis: String,
    pub snapshot: Option<String>,
    #[serde(default = "first_version", deserialize_with = "schema_version")]
    schema_version: Value,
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

#[derive(Debug, Deserialize, Serialize)]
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

    pub(crate) fn validate(&self) -> Result<(), String> {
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
        self.validate_acceptance()
    }

    fn validate_acceptance(&self) -> Result<(), String> {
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

fn first_version() -> Value {
    1.into()
}

fn schema_version<'de, D: Deserializer<'de>>(input: D) -> Result<Value, D::Error> {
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
        Ok(value)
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

const SCORECARD: &str =
    "# Forecast Scorecard\n\n| Period | Fitness (lower=better) | Per-line error |\n|---|--:|---|\n";

fn score_row<'a>(
    text: &mut String,
    label: &str,
    fitness: f64,
    errors: impl Iterator<Item = (&'a str, f64)>,
) {
    write!(text, "| {label} | {fitness:.4} | ").expect("write to String");
    for (index, (name, error)) in errors.enumerate() {
        if index != 0 {
            text.push_str(", ");
        }
        write!(text, "{name} {:+.1}%", error * 100.0).expect("write to String");
    }
    text.push_str(" |\n");
}

/// Render an in-memory scorecard in the supplied period order, skipping unscored periods.
/// Use [crate::CompanyWorkspace::render_scorecard] to read and publish a workspace scorecard.
pub fn render_scorecard(periods: &[(&str, Option<&crate::Score>)]) -> String {
    let mut text = String::from(SCORECARD);
    for &(label, score) in periods {
        if let Some(score) = score {
            score_row(
                &mut text,
                label,
                score.fitness,
                score.per_line.iter().map(|(k, v)| (k.as_str(), *v)),
            );
        }
    }
    text
}

pub(crate) fn scorecard(memory: &Dir, path: &Path) -> Result<Scorecard, (&'static str, String)> {
    let mut text = String::from(SCORECARD);
    let (snapshots, errors) = snapshots(memory).map_err(|error| ("invalid_snapshot", error))?;
    if !errors.is_empty() {
        return Err(("invalid_snapshot", errors.join("; ")));
    }
    let snapshot_count = snapshots.len();
    let mut scored_count = 0;
    for SavedSnapshot { label, score, .. } in snapshots {
        let Some(score) = score else { continue };
        score_row(
            &mut text,
            &label,
            score.fitness.0,
            score.per_line.iter().map(|(k, v)| (k.as_str(), v.0)),
        );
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

pub(crate) fn universal_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub(crate) fn corrections(memory: &Dir) -> Result<Vec<Correction>, String> {
    read_records(memory, "corrections", ".md")?
        .map(|(name, contents)| {
            Correction::from_record(&name, &contents?).map_err(|error| format!("{name}: {error}"))
        })
        .collect()
}

pub(crate) fn experiments(memory: &Dir) -> Result<Vec<Experiment>, String> {
    read_records(memory, "experiments", ".experiment.yaml")?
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
