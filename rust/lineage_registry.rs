use std::{collections::BTreeSet, fmt::Write};

use bigdecimal::ToPrimitive;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, DeserializeOwned},
};

use crate::{
    cash13_exports::yaml_label, inputs::space, python_text::numeric_text, xero_csv::quoted_list,
};

pub(crate) const SOURCE_KINDS: &[&str] = &[
    "local_file",
    "shared_folder",
    "accounting_system",
    "operating_system",
    "api",
    "public_filing",
    "manual",
];
pub(crate) const MAPPING_STATUSES: &[&str] = &["mapped", "ignored"];

pub(crate) const fn version_one() -> i64 {
    1
}

fn version_text(text: &str) -> Option<i64> {
    let text = text.trim_matches(space);
    if !text.is_ascii() {
        return None;
    }
    let text = numeric_text(text)?;
    match text.split_once('.') {
        Some((digits, fraction)) if !fraction.is_empty() && fraction.bytes().all(|b| b == b'0') => {
            digits.parse().ok()
        }
        None => text.parse().ok(),
        _ => None,
    }
}

pub(crate) fn saved_version<'de, D: Deserializer<'de>>(input: D) -> Result<i64, D::Error> {
    use yaml_serde::Value;
    match Value::deserialize(input)? {
        Value::Number(value) => value.as_i64().or_else(|| {
            value
                .as_f64()
                .filter(|value| value.fract() == 0.0)
                .and_then(|value| value.to_i64())
        }),
        Value::String(value) => version_text(&value),
        Value::Bool(value) => Some(i64::from(value)),
        _ => None,
    }
    .ok_or_else(|| de::Error::custom("schema_version must be an integer"))
}

fn default_mapping_status() -> String {
    "mapped".into()
}

/// The provenance and accounting periods of a source used by a workspace.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SourceRecord {
    pub source_id: String,
    pub kind: String,
    pub location: String,
    pub entity: String,
    pub currency: String,
    #[serde(default)]
    pub periods: Vec<String>,
    pub extraction_method: String,
    #[serde(default)]
    pub refreshed_at: String,
    #[serde(default)]
    pub notes: String,
}

impl SourceRecord {
    /// Supported provenance kinds.
    pub const KINDS: &'static [&'static str] = SOURCE_KINDS;

    pub(crate) fn validate(&mut self) -> Result<(), String> {
        check_source_id(&self.source_id)?;
        if !SOURCE_KINDS.contains(&self.kind.as_str()) {
            return Err(format!("unknown source kind: {}", self.kind));
        }
        for (name, field) in [
            ("location", &mut self.location),
            ("entity", &mut self.entity),
            ("extraction_method", &mut self.extraction_method),
        ] {
            *field = field.trim_matches(space).to_owned();
            if field.is_empty() {
                return Err(format!("{name} must not be empty"));
            }
        }
        let currency = self.currency.to_uppercase();
        if self.currency.chars().count() != 3 || currency.chars().count() != 3 {
            return Err("currency must contain exactly 3 characters after uppercasing".into());
        }
        self.currency = currency;
        let mut seen = BTreeSet::new();
        for period in &mut self.periods {
            *period = period.trim_matches(space).to_owned();
            if period.is_empty() {
                return Err("periods must not contain empty values".into());
            }
        }
        self.periods.retain(|period| seen.insert(period.clone()));
        Ok(())
    }
}

/// An exact mapping to a model target or an explicitly ignored source value.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MappingRule {
    pub source_id: String,
    pub source_value: String,
    pub target: String,
    #[serde(default = "default_mapping_status")]
    pub status: String,
    #[serde(default)]
    pub rationale: String,
}

impl MappingRule {
    /// Supported mapping statuses.
    pub const STATUSES: &'static [&'static str] = MAPPING_STATUSES;

    pub(crate) fn validate(&mut self) -> Result<(), String> {
        check_source_id(&self.source_id)?;
        for value in [
            &mut self.source_value,
            &mut self.target,
            &mut self.rationale,
        ] {
            let trimmed = value.trim_matches(space);
            if trimmed.len() != value.len() {
                *value = trimmed.to_owned();
            }
        }
        self.checked_mapping().map(|_| ())
    }

    // Public library callers can construct a MappingRule without reading a registry.
    // Borrow the normalised keys so direct checks need no copies of the registry.
    pub(crate) fn checked_mapping(&self) -> Result<(&str, Option<&str>), String> {
        let account = self.source_value.trim_matches(space);
        let target = self.target.trim_matches(space);
        if account.is_empty() {
            return Err("source_value must not be empty".into());
        }
        match self.status.as_str() {
            "mapped" if target.is_empty() => Err("mapped rules require a target".into()),
            "ignored" if self.rationale.trim_matches(space).is_empty() => {
                Err("ignored rules require a rationale".into())
            }
            "mapped" => Ok((account, Some(target))),
            "ignored" => Ok((account, None)),
            status => Err(format!("unknown mapping status: {status}")),
        }
    }

    fn key(&self) -> (&str, &str) {
        (&self.source_id, &self.source_value)
    }
}

pub(crate) fn check_source_id(id: &str) -> Result<(), String> {
    let mut bytes = id.bytes();
    if bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Ok(());
    }
    Err("source_id must start with a lowercase ASCII letter and contain only lowercase letters, digits or hyphens".into())
}

fn duplicates<T: Copy + Ord>(keys: impl Iterator<Item = T>) -> BTreeSet<T> {
    let mut seen = BTreeSet::new();
    keys.filter(|key| !seen.insert(*key)).collect()
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct SourceRegistry {
    #[serde(default = "version_one")]
    schema_version: i64,
    #[serde(default)]
    pub(crate) sources: Vec<SourceRecord>,
    #[serde(skip)]
    sorted: bool,
}

impl Default for SourceRegistry {
    fn default() -> Self {
        Self {
            schema_version: 1,
            sources: Vec::new(),
            sorted: true,
        }
    }
}

impl SourceRegistry {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let mut registry = parse_optional::<Self>(text)?;
        for source in &mut registry.sources {
            source.validate()?;
        }
        let repeated = duplicates(
            registry
                .sources
                .iter()
                .map(|source| source.source_id.as_str()),
        );
        if !repeated.is_empty() {
            return Err(format!("duplicate source IDs: {}", quoted_list(repeated)));
        }
        Ok(registry)
    }

    pub(crate) fn yaml(&self) -> String {
        let mut yaml = registry_header(self.schema_version, "sources", self.sources.is_empty());
        for source in &self.sources {
            writeln!(yaml, "- source_id: {}", scalar(&source.source_id)).expect("write to String");
            for (key, value) in [
                ("kind", &source.kind),
                ("location", &source.location),
                ("entity", &source.entity),
                ("currency", &source.currency),
            ] {
                field(&mut yaml, key, value);
            }
            sequence(&mut yaml, "periods", &source.periods);
            for (key, value) in [
                ("extraction_method", &source.extraction_method),
                ("refreshed_at", &source.refreshed_at),
                ("notes", &source.notes),
            ] {
                field(&mut yaml, key, value);
            }
        }
        yaml
    }

    pub(crate) fn register(
        &mut self,
        mut source: SourceRecord,
        overwrite: bool,
    ) -> Result<SourceRecord, String> {
        source.validate()?;
        if !self.sorted {
            self.sources.sort_by(|a, b| a.source_id.cmp(&b.source_id));
            self.sorted = true;
        }
        match self
            .sources
            .binary_search_by(|item| item.source_id.cmp(&source.source_id))
        {
            Ok(index) => {
                if !overwrite {
                    return Err(format!("source already registered: {}", source.source_id));
                }
                self.sources[index] = source.clone();
            }
            Err(index) => {
                self.sources.insert(index, source.clone());
            }
        }
        Ok(source)
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct MappingRegistry {
    #[serde(default = "version_one")]
    schema_version: i64,
    #[serde(default)]
    pub(crate) mappings: Vec<MappingRule>,
    #[serde(skip)]
    sorted: bool,
}

impl Default for MappingRegistry {
    fn default() -> Self {
        Self {
            schema_version: 1,
            mappings: Vec::new(),
            sorted: true,
        }
    }
}

impl MappingRegistry {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let mut registry = match Self::plain_rows(text) {
            Some(registry) => registry,
            None => parse_optional::<Self>(text)?,
        };
        Self::validate_rules(&mut registry.mappings)?;
        Ok(registry)
    }

    // Avoid building a YAML tree for the writer's fixed, plain records.
    // Any variation, including a quoted value other than '', goes through YAML.
    fn plain_rows(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()? != "schema_version: 1" || lines.next()? != "mappings:" {
            return None;
        }
        let mut registry = Self::default();
        while let Some(first) = lines.next() {
            let mut value = |prefix: &str| plain_value(lines.next()?, prefix);
            registry.mappings.push(MappingRule {
                source_id: plain_value(first, "- source_id: ")?,
                source_value: value("  source_value: ")?,
                target: value("  target: ")?,
                status: value("  status: ")?,
                rationale: value("  rationale: ")?,
            });
        }
        if registry.mappings.is_empty() {
            return None;
        }
        registry.sorted = false;
        Some(registry)
    }

    pub(crate) fn validate_rules(mappings: &mut [MappingRule]) -> Result<(), String> {
        for mapping in &mut *mappings {
            mapping.validate()?;
        }
        let repeated = duplicates(mappings.iter().map(MappingRule::key));
        if !repeated.is_empty() {
            let repeated: Vec<_> = repeated
                .into_iter()
                .map(|(source, value)| format!("{source}:{value}"))
                .collect();
            return Err(format!(
                "duplicate mapping keys: {}",
                quoted_list(repeated.iter().map(String::as_str))
            ));
        }
        Ok(())
    }

    pub(crate) fn yaml(&self) -> String {
        let mut yaml = registry_header(self.schema_version, "mappings", self.mappings.is_empty());
        for mapping in &self.mappings {
            writeln!(yaml, "- source_id: {}", scalar(&mapping.source_id)).expect("write to String");
            for (key, value) in [
                ("source_value", &mapping.source_value),
                ("target", &mapping.target),
                ("status", &mapping.status),
                ("rationale", &mapping.rationale),
            ] {
                field(&mut yaml, key, value);
            }
        }
        yaml
    }

    pub(crate) fn register(
        &mut self,
        mut rule: MappingRule,
        overwrite: bool,
    ) -> Result<MappingRule, String> {
        rule.validate()?;
        if !self.sorted {
            self.mappings.sort_by(|a, b| a.key().cmp(&b.key()));
            self.sorted = true;
        }
        let key = rule.key();
        match self.mappings.binary_search_by(|item| item.key().cmp(&key)) {
            Ok(index) => {
                if !overwrite {
                    return Err(format!(
                        "mapping already registered: {}:{}",
                        rule.source_id, rule.source_value
                    ));
                }
                self.mappings[index] = rule.clone();
            }
            Err(index) => {
                self.mappings.insert(index, rule.clone());
            }
        }
        Ok(rule)
    }
}

pub(crate) fn parse_optional<T: DeserializeOwned + Default>(text: &str) -> Result<T, String> {
    let mut data: yaml_serde::Value =
        yaml_serde::from_str(text).map_err(|error| error.to_string())?;
    if data.is_null() {
        return Ok(T::default());
    }
    data.apply_merge().map_err(|error| error.to_string())?;
    yaml_serde::from_value(data).map_err(|error| error.to_string())
}

pub(crate) fn registry_header(version: i64, key: &str, empty: bool) -> String {
    let tail = if empty { " []" } else { "" };
    format!("schema_version: {version}\n{key}:{tail}\n")
}

pub(crate) fn field(out: &mut String, key: &str, value: &str) {
    writeln!(out, "  {key}: {}", scalar(value)).expect("write to String");
}

pub(crate) fn sequence(out: &mut String, key: &str, items: &[String]) {
    if items.is_empty() {
        writeln!(out, "  {key}: []").expect("write to String");
    } else {
        writeln!(out, "  {key}:").expect("write to String");
        for item in items {
            writeln!(out, "  - {}", scalar(item)).expect("write to String");
        }
    }
}

fn plain_value(line: &str, prefix: &str) -> Option<String> {
    let text = line.strip_prefix(prefix)?;
    if text == "''" {
        return Some(String::new());
    }
    plain_scalar(text).then(|| text.to_owned())
}

fn plain_scalar(text: &str) -> bool {
    let period = text.len() == 7
        && text.as_bytes()[4] == b'-'
        && text
            .bytes()
            .enumerate()
            .all(|(i, byte)| i == 4 || byte.is_ascii_digit());
    (period || text.starts_with(|ch: char| ch.is_ascii_alphabetic()))
        && !text.ends_with(' ')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b" _-./@()".contains(&byte))
        && !matches!(
            text.to_ascii_lowercase().as_str(),
            "y" | "n" | "yes" | "no" | "on" | "off" | "true" | "false" | "null"
        )
}

pub(crate) fn scalar(text: &str) -> String {
    if text.is_empty() {
        "''".into()
    } else if plain_scalar(text) {
        text.into()
    } else {
        yaml_label(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_rules_trim_names_before_matching_duplicate_keys() {
        let input = "schema_version: 1\nmappings:\n- source_id: books\n  source_value: ' Rent '\n  target: ' cost '\n  rationale: ' rule '\n";
        let rules = MappingRegistry::parse(input).unwrap();
        let row = &rules.mappings[0];
        assert_eq!(
            (&*row.source_value, &*row.target, &*row.rationale),
            ("Rent", "cost", "rule")
        );
        let duplicate =
            format!("{input}- source_id: books\n  source_value: Rent\n  target: other\n");
        assert!(
            MappingRegistry::parse(&duplicate)
                .unwrap_err()
                .contains("duplicate mapping keys")
        );
    }

    #[test]
    fn plain_mappings_use_the_same_strings_and_checks_as_yaml() {
        let row = "- source_id: ledger\n  source_value: Sales (AU)\n  target: revenue\n  status: mapped\n  rationale: ''\n";
        let input = format!("schema_version: 1\nmappings:\n{row}");
        for text in [&input, &input.replace('\n', "\r\n")] {
            let decoded = MappingRegistry::plain_rows(text).unwrap();
            assert_eq!(
                decoded.yaml(),
                parse_optional::<MappingRegistry>(text).unwrap().yaml()
            );
            assert_eq!(MappingRegistry::parse(text).unwrap().yaml(), input);
        }
        assert!(
            MappingRegistry::parse(&format!("{input}{row}"))
                .unwrap_err()
                .contains("duplicate mapping")
        );
        for other in [
            "123",
            "null",
            "true",
            "'quoted'",
            "income # note",
            " ",
            "收入",
        ] {
            let text = input.replace("revenue", other);
            assert!(MappingRegistry::plain_rows(&text).is_none());
            assert_eq!(
                MappingRegistry::parse(&text).map(|r| r.yaml()),
                parse_optional::<MappingRegistry>(&text).map(|r| r.yaml())
            );
        }
        assert!(
            MappingRegistry::parse("schema_version: 1\nmappings:\n")
                .unwrap()
                .mappings
                .is_empty()
        );
        assert!(MappingRegistry::parse(&input.replace("  rationale: ''\n", "")).is_ok());
    }

    #[test]
    fn registry_merges_yaml_defaults_and_validates_the_resolved_scalar_types() {
        let yaml = "shared: &defaults\n  kind: manual\n  entity: Example\n  currency: aud\n  extraction_method: receipt\nsources:\n- <<: *defaults\n  source_id: account\n  location: sample.csv\n";
        assert_eq!(
            SourceRegistry::parse(yaml).unwrap().sources[0].currency,
            "AUD"
        );
        assert!(SourceRegistry::parse(&yaml.replace("sample.csv", "true")).is_err());
        assert!(
            MappingRegistry::parse(
                "mappings:\n- source_id: ledger\n  source_value: Sales\n  target: 100\n"
            )
            .is_err()
        );
    }

    #[test]
    fn register_sorts_unsorted_deserialised_registries_and_preserves_order() {
        let sources_yaml = "\
schema_version: 1
sources:
- source_id: zeta
  kind: manual
  location: z.csv
  entity: Example
  currency: AUD
  extraction_method: manual
- source_id: beta
  kind: manual
  location: b.csv
  entity: Example
  currency: AUD
  extraction_method: manual
";
        let mut sreg = SourceRegistry::parse(sources_yaml).unwrap();
        assert!(!sreg.sorted);
        let mk_source = |id: &str, loc: &str| SourceRecord {
            source_id: id.into(),
            kind: "manual".into(),
            location: loc.into(),
            entity: "Example".into(),
            currency: "AUD".into(),
            periods: Vec::new(),
            extraction_method: "manual".into(),
            refreshed_at: String::new(),
            notes: String::new(),
        };
        assert!(sreg.register(mk_source("zeta", "dup.csv"), false).is_err());
        assert!(sreg.sorted);
        sreg.register(mk_source("alpha", "a.csv"), false).unwrap();
        sreg.register(mk_source("mid", "m.csv"), false).unwrap();
        sreg.register(mk_source("beta", "b2.csv"), true).unwrap();
        let ids: Vec<_> = sreg.sources.iter().map(|s| s.source_id.as_str()).collect();
        assert_eq!(ids, ["alpha", "beta", "mid", "zeta"]);
        assert_eq!(sreg.sources[1].location, "b2.csv");

        let mappings_yaml = "\
schema_version: 1
mappings:
- source_id: ledger
  source_value: Zebra
  target: z
  status: mapped
  rationale: ''
- source_id: ledger
  source_value: Beta
  target: b
  status: mapped
  rationale: ''
";
        let mut mreg = MappingRegistry::parse(mappings_yaml).unwrap();
        assert!(!mreg.sorted);
        let mk_rule = |value: &str, target: &str| MappingRule {
            source_id: "ledger".into(),
            source_value: value.into(),
            target: target.into(),
            status: "mapped".into(),
            rationale: String::new(),
        };
        assert!(mreg.register(mk_rule("Zebra", "dup"), false).is_err());
        assert!(mreg.sorted);
        mreg.register(mk_rule("Alpha", "a"), false).unwrap();
        mreg.register(mk_rule("Mid", "m"), false).unwrap();
        mreg.register(mk_rule("Beta", "b2"), true).unwrap();
        let keys: Vec<_> = mreg
            .mappings
            .iter()
            .map(|r| r.source_value.as_str())
            .collect();
        assert_eq!(keys, ["Alpha", "Beta", "Mid", "Zebra"]);
        assert_eq!(mreg.mappings[1].target, "b2");
    }
}
