//! A read-only comparison of two exports of the same Xero source.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    marker::PhantomData,
    path::{Path, PathBuf},
};

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, Visitor},
};

use crate::{
    MappingRule, SourceRecord, XeroAccountIdentity, inputs::space,
    lineage_registry::MappingRegistry, read_xero_report, xero_csv::file_error,
};

type MappingValue = (String, String, String);
type MappingChange = (String, Option<MappingValue>, Option<MappingValue>);
type TrackingChange = (String, Vec<String>, Vec<String>);

/// A text item or a list of periods from a source record.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum XeroSourceValue {
    Text(String),
    Periods(Vec<String>),
}

/// Changes between two supplied Xero exports and their source metadata.
#[derive(Debug, Serialize)]
pub struct XeroReimportComparison {
    pub source_id: String,
    pub added: Vec<XeroAccountIdentity>,
    pub removed: Vec<XeroAccountIdentity>,
    pub renamed: Vec<(String, String, String)>,
    pub tracking_changed: Vec<TrackingChange>,
    pub mapping_changed: Vec<MappingChange>,
    pub unmapped: Vec<String>,
    pub ignored: Vec<String>,
    pub source_changed: Vec<(&'static str, XeroSourceValue, XeroSourceValue)>,
}

fn index(accounts: &[XeroAccountIdentity]) -> Result<BTreeMap<&str, XeroAccountIdentity>, String> {
    let mut result = BTreeMap::new();
    for original in accounts {
        let code = original.code.trim_matches(space);
        if code.is_empty()
            || code != original.code
            || original.name.trim_matches(space).is_empty()
            || result.contains_key(code)
        {
            return Err("account identities require unique non-empty codes and names".into());
        }
        let mut account = original.clone();
        account.tracking_options.sort();
        account.tracking_options.dedup();
        result.insert(code, account);
    }
    Ok(result)
}

fn rules(source: &str, mappings: &[MappingRule]) -> BTreeMap<String, MappingValue> {
    mappings
        .iter()
        .filter(|rule| rule.source_id == source)
        .map(|rule| {
            (
                rule.source_value.clone(),
                (
                    rule.status.clone(),
                    rule.target.clone(),
                    rule.rationale.clone(),
                ),
            )
        })
        .collect()
}

fn metadata(source: SourceRecord) -> [(&'static str, XeroSourceValue); 6] {
    use XeroSourceValue::{Periods, Text};
    [
        ("kind", Text(source.kind)),
        ("location", Text(source.location)),
        ("periods", Periods(source.periods)),
        ("extraction_method", Text(source.extraction_method)),
        ("refreshed_at", Text(source.refreshed_at)),
        ("notes", Text(source.notes)),
    ]
}

/// Compare two exports with exact account-code mapping keys.
///
/// An account absent from the new export may still exist in the chart. The
/// comparison covers the supplied files and makes no change to mappings.
///
/// # Errors
///
/// Returns an error for invalid records or differences in source ID, entity
/// or currency.
pub fn compare_xero_reimport(
    previous: &[XeroAccountIdentity],
    current: &[XeroAccountIdentity],
    previous_source: &SourceRecord,
    current_source: &SourceRecord,
    mappings: &[MappingRule],
    previous_mappings: Option<&[MappingRule]>,
) -> Result<XeroReimportComparison, String> {
    let (mut previous_source, mut current_source) =
        (previous_source.clone(), current_source.clone());
    previous_source.validate()?;
    current_source.validate()?;
    for (field, before, after) in [
        (
            "source_id",
            &previous_source.source_id,
            &current_source.source_id,
        ),
        ("entity", &previous_source.entity, &current_source.entity),
        (
            "currency",
            &previous_source.currency,
            &current_source.currency,
        ),
    ] {
        if before != after {
            return Err(format!("re-import {field} differs"));
        }
    }
    let before = index(previous)?;
    let after = index(current)?;
    let source_id = current_source.source_id.clone();
    let mut mappings = mappings.to_vec();
    MappingRegistry::validate_rules(&mut mappings)?;
    let new_rules = rules(&source_id, &mappings);
    let old_rules = match previous_mappings {
        Some(previous_mappings) => {
            let mut previous_mappings = previous_mappings.to_vec();
            MappingRegistry::validate_rules(&mut previous_mappings)?;
            Some(rules(&source_id, &previous_mappings))
        }
        None => None,
    };
    let old_rules = old_rules.as_ref().unwrap_or(&new_rules);

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut renamed = Vec::new();
    let mut tracking_changed = Vec::new();
    let mut mapping_changed = Vec::new();
    let mut unmapped = Vec::new();
    let mut ignored = Vec::new();
    for code in before
        .keys()
        .chain(after.keys())
        .copied()
        .collect::<BTreeSet<_>>()
    {
        match (before.get(code), after.get(code)) {
            (Some(previous), Some(current)) => {
                if previous.name != current.name {
                    renamed.push((code.into(), previous.name.clone(), current.name.clone()));
                }
                if previous.tracking_options != current.tracking_options {
                    tracking_changed.push((
                        code.into(),
                        previous.tracking_options.clone(),
                        current.tracking_options.clone(),
                    ));
                }
            }
            (Some(previous), None) => removed.push(previous.clone()),
            (None, Some(current)) => added.push(current.clone()),
            (None, None) => unreachable!("the code appears in at least one export"),
        }
        let old_rule = old_rules.get(code);
        let new_rule = new_rules.get(code);
        if old_rule != new_rule {
            mapping_changed.push((code.into(), old_rule.cloned(), new_rule.cloned()));
        }
        if after.contains_key(code) {
            match new_rule {
                None => unmapped.push(code.into()),
                Some((status, ..)) if status == "ignored" => ignored.push(code.into()),
                Some(_) => {}
            }
        }
    }
    let source_changed = metadata(previous_source)
        .into_iter()
        .zip(metadata(current_source))
        .filter_map(|((name, before), (_, after))| {
            (before != after).then_some((name, before, after))
        })
        .collect();
    Ok(XeroReimportComparison {
        source_id,
        added,
        removed,
        renamed,
        tracking_changed,
        mapping_changed,
        unmapped,
        ignored,
        source_changed,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    report: PathBuf,
    source: JsonObject<SourceRecord>,
    #[serde(default)]
    tracking_comparison: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Comparison {
    previous: JsonObject<Export>,
    current: JsonObject<Export>,
    #[serde(default)]
    mappings: Vec<JsonObject<MappingRule>>,
    previous_mappings: Option<Vec<JsonObject<MappingRule>>>,
}

struct JsonObject<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for JsonObject<T> {
    fn deserialize<D: Deserializer<'de>>(source: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = JsonObject<T>;

            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(map)).map(JsonObject)
            }
        }
        source.deserialize_map(ObjectVisitor(PhantomData))
    }
}

/// Read a JSON comparison file and its two named exports.
/// Relative report paths are relative to the comparison file.
///
/// # Errors
///
/// Returns an error for unreadable files or invalid comparison inputs.
pub fn xero_reimport_from_file(path: &Path) -> Result<XeroReimportComparison, String> {
    let contents = fs::read_to_string(path).map_err(|error| file_error(path, error))?;
    let JsonObject(input): JsonObject<Comparison> =
        serde_json::from_str(contents.strip_prefix('\u{feff}').unwrap_or(&contents))
            .map_err(|error| format!("{}: {error}", path.display()))?;
    let folder = path.parent().unwrap_or_else(|| Path::new("."));
    let JsonObject(old) = input.previous;
    let JsonObject(new) = input.current;
    let previous = read_xero_report(&folder.join(&old.report), old.tracking_comparison)?;
    let current = read_xero_report(&folder.join(&new.report), new.tracking_comparison)?;
    let rules = |rows: Vec<JsonObject<MappingRule>>| {
        rows.into_iter()
            .map(|JsonObject(rule)| rule)
            .collect::<Vec<_>>()
    };
    let prior = input.previous_mappings.map(rules);
    compare_xero_reimport(
        &previous.account_identities()?,
        &current.account_identities()?,
        &old.source.0,
        &new.source.0,
        &rules(input.mappings),
        prior.as_deref(),
    )
}
