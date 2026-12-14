use std::{collections::BTreeMap, ffi::OsString, num::NonZeroUsize, path::PathBuf};

use au_fpa_pack::{
    CompanyEntrypoint, ConnectorManifest, Correction, DEFAULT_INTAKE_QUESTION_LIMIT, Experiment,
    IntakeRecord, MappingRule, ReconciliationControls, SourceRecord,
};
use serde::de::{Deserializer, Error as _, MapAccess, Visitor};
use serde_json::{Value, value::RawValue};

use crate::python_text::{numeric_text, quote};

use super::{
    CONNECTOR_SCAFFOLD, CONNECTOR_VALIDATE, CORRECTION_EXTRA, CORRECTION_REQUIRED,
    ENTRYPOINT_EXTRA, ENTRYPOINT_REQUIRED, INTAKE_EXTRA, INTAKE_REQUIRED, MAPPING_EXTRA,
    MAPPING_REQUIRED, ONBOARDING_EXTRA, RECONCILE, RECONCILE_EXTRA, SOURCE_EXTRA, SOURCE_REQUIRED,
};

pub(super) struct Arguments {
    pub(super) root: PathBuf,
    pub(super) repeated_values: BTreeMap<&'static str, Vec<String>>,
    pub(super) flags: BTreeMap<&'static str, String>,
    pub(super) limit: NonZeroUsize,
    pub(super) confidence: Option<f64>,
    pub(super) override_value: Option<f64>,
}

impl Arguments {
    pub(super) fn take(&mut self, flag: &str) -> String {
        self.flags.remove(flag).unwrap_or_default()
    }

    pub(super) fn take_many(&mut self, flag: &str) -> Vec<String> {
        self.repeated_values.remove(flag).unwrap_or_default()
    }
}

pub(super) fn options(command: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match command {
        "init" => (&[], &["--business-name"]),
        "status" | "doctor" => (&[], &[]),
        "intake-next" => (&[], &["--limit"]),
        "intake-record" => (INTAKE_REQUIRED, INTAKE_EXTRA),
        "entrypoint-register" => (ENTRYPOINT_REQUIRED, ENTRYPOINT_EXTRA),
        "entrypoint-list" => (&[], &["--kind"]),
        "correction-record" => (CORRECTION_REQUIRED, CORRECTION_EXTRA),
        "correction-list" | "experiment-list" => (&[], &["--status"]),
        "scorecard-render" => (&[], &[]),
        "context-pack" => (&["--task"], &["--category", "--limit"]),
        CONNECTOR_SCAFFOLD => (
            &[
                "--name",
                "--source-id",
                "--description",
                "--auth-method",
                "--fixture",
            ],
            &["--account-column", "--amount-column", "--overwrite"],
        ),
        CONNECTOR_VALIDATE => (&["--name"], &[]),
        "connector-list" => (&[], &["--source-id"]),
        "onboarding-render" => (&["--proposal-summary"], ONBOARDING_EXTRA),
        "source-register" => (SOURCE_REQUIRED, SOURCE_EXTRA),
        "source-list" => (&[], &["--kind"]),
        "mapping-register" => (MAPPING_REQUIRED, MAPPING_EXTRA),
        "mapping-list" => (&[], &["--source-id", "--status"]),
        RECONCILE => (&["--source-id"], RECONCILE_EXTRA),
        _ => unreachable!("validated workspace command"),
    }
}

pub(super) fn is_switch(flag: &str) -> bool {
    matches!(flag, "--overwrite" | "--allow-unmapped")
}

fn intake_limit(value: &str) -> Result<Option<NonZeroUsize>, String> {
    let invalid = || format!("argument --limit: invalid int value: {}", quote(value));
    let number = numeric_text(value).ok_or_else(invalid)?;
    let digits = number.strip_prefix(['+', '-']).unwrap_or(&number);
    if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return Err(invalid());
    }
    if number.starts_with('-') || digits.bytes().all(|digit| digit == b'0') {
        return Ok(None);
    }
    // A question round cannot contain more than the question bank.
    Ok(Some(number.parse().unwrap_or(NonZeroUsize::MAX)))
}

fn float_argument(value: &str, flag: &str) -> Result<f64, String> {
    numeric_text(value)
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| format!("argument {flag}: invalid float value: {}", quote(value)))
}

fn resolve_flag(
    key: &str,
    text: &str,
    required: &[&'static str],
    extra: &[&'static str],
) -> Result<&'static str, String> {
    if required.contains(&key) || extra.contains(&key) {
        return required
            .iter()
            .chain(extra)
            .copied()
            .find(|name| *name == key)
            .ok_or_else(|| format!("unrecognized arguments: {text}"));
    }
    let mut known = required
        .iter()
        .chain(extra)
        .copied()
        .filter(|name| key.len() > 2 && name.starts_with(key));
    let flag = known.next();
    if let (Some(a), Some(b)) = (flag, known.next()) {
        return Err(format!("ambiguous option: {key} could match {a}, {b}"));
    }
    flag.ok_or_else(|| format!("unrecognized arguments: {text}"))
}

fn validate_choice(command: &str, flag: &str, value: &str) -> Result<(), String> {
    let choices = match flag {
        "--kind" if matches!(command, "entrypoint-register" | "entrypoint-list") => {
            CompanyEntrypoint::KINDS
        }
        "--kind" => SourceRecord::KINDS,
        "--status" if matches!(command, "correction-record" | "correction-list") => {
            Correction::STATUSES
        }
        "--status" if command == "experiment-list" => Experiment::STATUSES,
        "--status" => MappingRule::STATUSES,
        "--source-type" => IntakeRecord::SOURCE_TYPES,
        "--type" => Correction::TYPES,
        "--auth-method" => ConnectorManifest::AUTH_METHODS,
        _ => &[],
    };
    if !choices.is_empty() && !choices.contains(&value) {
        let choices = choices
            .iter()
            .map(|choice| quote(choice))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "argument {flag}: invalid choice: {} (choose from {choices})",
            quote(value)
        ));
    }
    Ok(())
}

struct ParseState {
    repeated_values: BTreeMap<&'static str, Vec<String>>,
    flags: BTreeMap<&'static str, String>,
    limit: Option<NonZeroUsize>,
    confidence: Option<f64>,
    override_value: Option<f64>,
}

impl ParseState {
    fn record_option(
        &mut self,
        command: &str,
        flag: &'static str,
        value: &str,
    ) -> Result<(), String> {
        validate_choice(command, flag, value)?;
        match flag {
            "--period" | "--source" | "--input" | "--output" | "--category" | "--connector"
            | "--model-component" | "--generated-skill" | "--risk" | "--validation-check" => {
                self.repeated_values
                    .entry(flag)
                    .or_default()
                    .push(value.into());
            }
            "--limit" => self.limit = intake_limit(value)?,
            "--confidence" => self.confidence = Some(float_argument(value, flag)?),
            "--override-value" => self.override_value = Some(float_argument(value, flag)?),
            _ => {
                self.flags.insert(flag, value.into());
            }
        }
        Ok(())
    }
    fn parse_flag<'a>(
        &mut self,
        command: &str,
        text: &str,
        required: &[&'static str],
        extra: &[&'static str],
        items: &mut std::slice::Iter<'a, OsString>,
    ) -> Result<(), String> {
        let (key, inline) = text
            .split_once('=')
            .map_or((text, None), |(key, value)| (key, Some(value)));
        let flag = resolve_flag(key, text, required, extra)?;
        if is_switch(flag) {
            if let Some(inline) = inline {
                return Err(format!(
                    "argument {flag}: ignored explicit argument {}",
                    quote(inline)
                ));
            }
            self.flags.insert(flag, String::new());
            return Ok(());
        }
        let value = inline
            .or_else(|| {
                items
                    .next()
                    .and_then(|part| part.to_str())
                    .filter(|part| !part.starts_with("--"))
            })
            .ok_or_else(|| format!("argument {flag}: expected one argument"))?;
        self.record_option(command, flag, value)
    }
    fn new(command: &str) -> Self {
        Self {
            repeated_values: BTreeMap::new(),
            flags: BTreeMap::new(),
            limit: Some(if command == "context-pack" {
                NonZeroUsize::new(8).expect("default context limit is positive")
            } else {
                DEFAULT_INTAKE_QUESTION_LIMIT
            }),
            confidence: None,
            override_value: None,
        }
    }
}

pub(super) fn parse(command: &str, items: &[OsString]) -> Result<Arguments, String> {
    let (required, extra) = options(command);
    let mut root = None;
    let mut state = ParseState::new(command);
    let mut positional = false;
    let mut items = items.iter();
    while let Some(arg) = items.next() {
        if !positional && arg == "--" {
            positional = true;
            continue;
        }
        if !positional && let Some(text) = arg.to_str().filter(|text| text.starts_with("--")) {
            state.parse_flag(command, text, required, extra, &mut items)?;
        } else if root.is_none()
            && (positional || !arg.as_encoded_bytes().starts_with(b"-") || arg == "-")
        {
            root = Some(PathBuf::from(arg));
        } else {
            return Err(format!("unrecognized arguments: {}", arg.to_string_lossy()));
        }
    }
    let missing: Vec<_> = required
        .iter()
        .filter(|&&name| !state.flags.contains_key(name))
        .copied()
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "the following arguments are required: {}",
            missing.join(", ")
        ));
    }
    Ok(Arguments {
        root: root.unwrap_or_else(|| PathBuf::from(".")),
        repeated_values: state.repeated_values,
        limit: state.limit.ok_or("--limit must be at least 1")?,
        confidence: state.confidence,
        override_value: state.override_value,
        flags: state.flags,
    })
}

pub(super) fn parse_entrypoint(args: &mut Arguments) -> Result<CompanyEntrypoint, String> {
    let command: Value =
        serde_json::from_str(&args.take("--command-json")).map_err(|error| error.to_string())?;
    let command = serde_json::from_value::<Vec<String>>(command)
        .ok()
        .filter(|words| !words.is_empty())
        .ok_or("--command-json must be a non-empty JSON array of strings")?;
    Ok(CompanyEntrypoint {
        name: args.take("--name"),
        kind: args.take("--kind"),
        description: args.take("--description"),
        command,
        working_directory: args
            .flags
            .remove("--working-directory")
            .unwrap_or_else(|| ".".into()),
        inputs: args.take_many("--input"),
        outputs: args.take_many("--output"),
    })
}

pub(super) fn expected_totals(input: &str) -> Result<BTreeMap<String, f64>, String> {
    struct ExpectedTotals;

    impl<'de> Visitor<'de> for ExpectedTotals {
        type Value = BTreeMap<String, f64>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON object of finite numeric totals")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut values = BTreeMap::new();
            while let Some((target, amount)) = map.next_entry::<String, Box<RawValue>>()? {
                if values.contains_key(&target) {
                    return Err(A::Error::custom(format!(
                        "duplicate expected account: {target}"
                    )));
                }
                let number = amount.get();
                // Python's JSON decoder treats -0 as an integer zero.
                let number = if number == "-0" { "0" } else { number };
                let amount = number
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .ok_or_else(|| {
                        A::Error::custom(
                            "--expected-json must be a JSON object of finite numeric totals",
                        )
                    })?;
                values.insert(target, amount);
            }
            Ok(values)
        }
    }

    let mut parser = serde_json::Deserializer::from_str(input);
    let totals = parser
        .deserialize_map(ExpectedTotals)
        .map_err(|error| error.to_string())?;
    parser.end().map_err(|error| error.to_string())?;
    Ok(totals)
}

pub(super) fn tolerances(args: &Arguments) -> Result<ReconciliationControls<'static>, String> {
    let mut controls = ReconciliationControls::default();
    for (flag, destination) in [
        ("--tolerance", &mut controls.tolerance),
        ("--abs-tolerance", &mut controls.abs_tolerance),
    ] {
        if let Some(value) = args.flags.get(flag) {
            *destination = float_argument(value, flag)?;
            if *destination < 0.0 {
                return Err(format!("{flag} must be non-negative"));
            }
        }
    }
    Ok(controls)
}
