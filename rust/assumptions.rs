//! Report the model's effective inputs and where each value came from.

use std::collections::{BTreeMap, BTreeSet};

use saphyr_parser::{Event, Parser, ScalarStyle};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use yaml_serde::Value as Yaml;

use crate::depreciation_json::sha256;
use crate::entity::Entity;

type Methods = BTreeMap<&'static str, String>;

#[derive(PartialEq)]
struct Input {
    value: Value,
    origin: &'static str,
}

type Inputs = BTreeMap<String, Input>;

/// One effective input and its previous value, if a comparison was requested.
#[derive(Debug, Serialize)]
pub struct Assumption {
    pub path: String,
    pub value: Value,
    pub origin: Option<&'static str>,
    pub previous_value: Value,
    pub previous_origin: Option<&'static str>,
    pub change: &'static str,
}

/// Review of validated inputs, with digests of the original configuration text.
#[derive(Debug, Serialize)]
pub struct AssumptionReport {
    pub assumption_schema: u8,
    pub requires_review: bool,
    pub comparable: bool,
    pub scope_changes: Vec<&'static str>,
    pub method_changes: Vec<&'static str>,
    pub methods: Methods,
    pub previous_methods: Methods,
    pub meaning: &'static str,
    pub assumptions: Vec<Assumption>,
    pub config_sha256: String,
    pub previous_config_sha256: Option<String>,
}

enum Container {
    Mapping { next_is_key: bool },
    Sequence,
}

fn take_key(containers: &mut [Container]) -> bool {
    let Some(Container::Mapping { next_is_key }) = containers.last_mut() else {
        return false;
    };
    let is_key = *next_is_key;
    *next_is_key = !is_key;
    is_key
}

fn check_merge_keys(config: &str) -> Result<(), String> {
    // The YAML value tree erases scalar style. Inspect the original key events
    // before accepting any merge, including a key supplied through an alias.
    let mut containers = Vec::new();
    let mut literal_anchors = BTreeSet::new();
    for event in Parser::new_from_str(config) {
        let (event, span) = event.map_err(|error| error.to_string())?;
        let literal = match event {
            Event::Scalar(value, style, anchor, tag) => {
                let key = take_key(&mut containers);
                let is_merge = tag.as_ref().map_or(style == ScalarStyle::Plain, |tag| {
                    tag.handle == "tag:yaml.org,2002:" && tag.suffix == "merge"
                });
                let literal = value == "<<" && !is_merge;
                if literal && anchor != 0 {
                    literal_anchors.insert(anchor);
                }
                key && literal
            }
            Event::Alias(anchor) => take_key(&mut containers) && literal_anchors.contains(&anchor),
            Event::MappingStart(..) => {
                take_key(&mut containers);
                containers.push(Container::Mapping { next_is_key: true });
                false
            }
            Event::SequenceStart(..) => {
                take_key(&mut containers);
                containers.push(Container::Sequence);
                false
            }
            Event::MappingEnd | Event::SequenceEnd => {
                containers.pop();
                false
            }
            _ => false,
        };
        if literal {
            return Err(format!(
                "literal '<<' mapping key at line {}",
                span.start.line()
            ));
        }
    }
    Ok(())
}

fn merge_config(node: &mut Yaml) -> Result<bool, String> {
    let mut merged = false;
    match node {
        Yaml::Mapping(mapping) => {
            // Resolve merges inside operands before their keys enter the parent.
            for value in mapping.values_mut() {
                merged |= merge_config(value)?;
            }
            if mapping.contains_key("<<") {
                node.apply_merge().map_err(|error| error.to_string())?;
                merged = true;
            }
        }
        Yaml::Sequence(items) => {
            for value in items {
                merged |= merge_config(value)?;
            }
        }
        Yaml::Tagged(_) => return Err("custom tags are unsupported in model assumptions".into()),
        _ => {}
    }
    Ok(merged)
}

fn segment(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

fn named_rows(items: Vec<Value>, raw: Option<&Yaml>, path: &str, rows: &mut Inputs) -> Value {
    let mut names = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        let fields: Map<String, Value> =
            serde_json::from_value(item).expect("validated named line serialises as an object");
        let name = fields["name"].as_str().expect("validated line name");
        let child = format!("{path}/{}", segment(name));
        names.push(Value::String(name.into()));
        insert_rows(
            fields,
            raw.and_then(|source| source.get(index)),
            &child,
            rows,
        );
    }
    names.sort_unstable_by(|a, b| a.as_str().cmp(&b.as_str()));
    Value::Array(names)
}

fn insert_rows(fields: Map<String, Value>, raw: Option<&Yaml>, parent: &str, rows: &mut Inputs) {
    for (name, value) in fields {
        let path = format!("{parent}/{name}");
        let supplied = raw.and_then(|object| object.get(name.as_str()));
        let origin = if supplied.is_some() {
            "supplied"
        } else {
            "default"
        };
        let value = match value {
            Value::Object(children) if path == "/income_tax/payments" => {
                let mut months = Vec::with_capacity(children.len());
                for (month, value) in children {
                    rows.insert(
                        format!("{path}/{}", segment(&month)),
                        Input { value, origin },
                    );
                    months.push(Value::String(month));
                }
                Value::Array(months)
            }
            Value::Object(children) => {
                insert_rows(children, supplied, &path, rows);
                Value::String("present".into())
            }
            Value::Array(items)
                if !items.is_empty()
                    && parent.is_empty()
                    && matches!(name.as_str(), "channels" | "opex" | "debt") =>
            {
                named_rows(items, supplied, &path, rows)
            }
            value => value,
        };
        rows.insert(path, Input { value, origin });
    }
}

pub(crate) fn model_yaml(config: &str) -> Result<Yaml, String> {
    let mut supplied: Yaml = yaml_serde::from_str(config).map_err(|error| error.to_string())?;
    if merge_config(&mut supplied)? {
        check_merge_keys(config)?;
    }
    Ok(supplied)
}

fn parse(config: &str) -> Result<(Inputs, Methods), String> {
    let supplied = model_yaml(config)?;
    let mut model = Entity::deserialize(&supplied).map_err(|error| error.to_string())?;
    model.check_assumptions()?;
    let raw = serde_json::to_value(model).map_err(|error| error.to_string())?;
    let effective: Map<String, Value> =
        serde_json::from_value(raw).expect("entity config serialises as an object");
    let capital = &effective["working_capital"];
    let receipts = if capital["collection_profile"].is_null() {
        "DSO days"
    } else {
        "Collection profile"
    };
    let income_tax = if effective["income_tax"].is_null() {
        "Monthly tax approximation"
    } else {
        "Income-year provision with explicit cash payments"
    };
    let methods = BTreeMap::from([
        ("receipts", receipts.into()),
        (
            "inventory",
            capital["inventory_basis"]
                .as_str()
                .expect("inventory method")
                .into(),
        ),
        ("income_tax", income_tax.into()),
    ]);
    let mut rows = BTreeMap::new();
    insert_rows(effective, Some(&supplied), "", &mut rows);
    Ok((rows, methods))
}

fn row(
    path: String,
    current: Option<Input>,
    previous: Option<Input>,
    compared: bool,
) -> Assumption {
    let change = match (&current, &previous, compared) {
        (_, _, false) => "not_compared",
        (None, _, true) => "removed",
        (_, None, true) => "added",
        (current, previous, true) if current == previous => "unchanged",
        _ => "changed",
    };
    let origin = current.as_ref().map(|item| item.origin);
    let previous_origin = previous.as_ref().map(|item| item.origin);
    Assumption {
        path,
        value: current.map_or(Value::Null, |item| item.value),
        origin,
        previous_value: previous.map_or(Value::Null, |item| item.value),
        previous_origin,
        change,
    }
}

/// Report supplied and default model assumptions, optionally comparing a previous YAML config.
///
/// Input digests cover the exact UTF-8 bytes. Seasonality remains in the units
/// supplied in the configuration. The report performs no forecast.
pub fn model_assumptions(config: &str, previous: Option<&str>) -> Result<AssumptionReport, String> {
    let (mut current, methods) = parse(config)?;
    let (mut old, previous_methods) = previous
        .map(parse)
        .transpose()
        .map_err(|error| format!("previous configuration: {error}"))?
        .unwrap_or_default();
    let compared = previous.is_some();
    let scope_changes: Vec<_> = [
        ("name", "/name"),
        ("start_month", "/start_month"),
        ("horizon_months", "/horizon_months"),
    ]
    .into_iter()
    .filter(|&(_, path)| {
        compared
            && current.get(path).map(|item| &item.value) != old.get(path).map(|item| &item.value)
    })
    .map(|(name, _)| name)
    .collect();
    let method_changes: Vec<_> = ["receipts", "inventory", "income_tax"]
        .into_iter()
        .filter(|&key| compared && methods.get(key) != previous_methods.get(key))
        .collect();
    let paths: BTreeSet<_> = current.keys().chain(old.keys()).cloned().collect();
    let assumptions = paths
        .into_iter()
        .map(|path| {
            let now = current.remove(&path);
            let before = old.remove(&path);
            row(path, now, before, compared)
        })
        .collect();
    Ok(AssumptionReport {
        assumption_schema: 1,
        requires_review: true,
        comparable: compared && scope_changes.is_empty() && method_changes.is_empty(),
        scope_changes,
        method_changes,
        methods,
        previous_methods,
        meaning: concat!(
            "Effective configuration inputs only. Supplied does not mean sourced or approved. ",
            "Defaults require review. No forecast or statutory calculation is performed."
        ),
        assumptions,
        config_sha256: sha256(config.as_bytes()),
        previous_config_sha256: previous.map(|text| sha256(text.as_bytes())),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const BASE: &str = r#"
name: Croft Survey
start_month: 2026-07
tax_rate: 0.25
working_capital: {dso_days: 30, dpo_days: 22, dio_days: 13}
channels:
  - name: "Field/Site~"
    annual_revenue: 72000
    seasonality: [2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]
    cogs_pct: 0.35
"#;

    fn assumption<'a>(report: &'a AssumptionReport, path: &str) -> &'a Assumption {
        report
            .assumptions
            .iter()
            .find(|row| row.path == path)
            .unwrap()
    }

    #[test]
    fn preserves_origins_and_unnormalised_weights() {
        let current = format!("{BASE}opening_balances: {{cash: 0}}\n");
        let report = model_assumptions(&current, Some(BASE)).unwrap();
        assert!(report.comparable);
        assert_ne!(
            Some(&report.config_sha256),
            report.previous_config_sha256.as_ref()
        );
        let opening = assumption(&report, "/opening_balances/cash");
        assert_eq!(opening.value, json!(0.0));
        assert_eq!(opening.previous_value, opening.value);
        assert_eq!(opening.origin, Some("supplied"));
        assert_eq!(opening.previous_origin, Some("default"));
        assert_eq!(opening.change, "changed");
        let weights = assumption(&report, "/channels/Field~1Site~0/seasonality");
        assert_eq!(weights.value[0], json!(2.0));
        assert_eq!(weights.change, "unchanged");
    }

    #[test]
    fn resolves_nested_merges_before_defaults() {
        let merged = BASE.replace(
            "{dso_days: 30, dpo_days: 22, dio_days: 13}",
            "{<<: [{<<: {dso_days: 30}, dpo_days: 22}, {dso_days: 65, dio_days: 40}], dio_days: 13}",
        );
        let report = model_assumptions(&merged, Some(BASE)).unwrap();
        let dso = assumption(&report, "/working_capital/dso_days");
        assert_eq!(dso.value, json!(30.0));
        assert_eq!(dso.change, "unchanged");
        assert_eq!(dso.origin, Some("supplied"));
        assert_eq!(
            assumption(&report, "/working_capital/dio_days").value,
            json!(13.0)
        );
    }

    #[test]
    fn distinguishes_literal_and_aliased_merge_keys() {
        for key in [r#""<<""#, "!!str <<", "*literal "] {
            let invalid = BASE
                .replace("name: Croft Survey", r#"name: &literal "<<""#)
                .replace("dso_days: 30", &format!("{key}: {{dso_days: 30}}"));
            let error = model_assumptions(&invalid, None).unwrap_err();
            assert!(error.contains("literal '<<'"), "{key}: {error}");
        }
        let name = BASE.replace("name: Croft Survey", r#"name: "<<""#);
        let report = model_assumptions(&name, None).unwrap();
        assert_eq!(assumption(&report, "/name").value, json!("<<"));
    }

    #[test]
    fn refuses_invalid_current_and_previous_inputs() {
        let invalid = BASE.replace("dso_days: 30", "dso_days: -1");
        assert!(model_assumptions(&invalid, None).is_err());
        assert!(
            model_assumptions(BASE, Some(&invalid))
                .unwrap_err()
                .starts_with("previous configuration: ")
        );
    }
}
