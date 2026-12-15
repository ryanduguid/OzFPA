//! Saved company commands and the files they describe.

use std::fmt::Write;

use indexmap::IndexSet;
use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    inputs::space,
    lineage_registry::{
        check_source_id, field, parse_optional, registry_header, saved_version, scalar, sequence,
        version_one,
    },
};

pub(crate) const ENTRYPOINTS_FILE: &str = "entrypoints.yaml";

/// A named workspace command and its declared file inputs and outputs.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CompanyEntrypoint {
    pub name: String,
    pub kind: String,
    pub description: String,
    pub command: Vec<String>,
    #[serde(default = "workspace_directory", deserialize_with = "saved_directory")]
    pub working_directory: String,
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<String>,
}

fn workspace_directory() -> String {
    ".".into()
}

fn saved_directory<'de, D: Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(input)?.unwrap_or_else(workspace_directory))
}

pub(crate) fn relative(text: &str) -> bool {
    let text = text.trim_matches(space);
    !text.is_empty() && !text.starts_with('/') && !text.split('/').any(|part| part == "..")
}

pub(crate) fn normalise_path(text: &str) -> Result<String, String> {
    if !relative(text) {
        return Err("path must be a non-empty relative path without '..'".into());
    }
    let path = text
        .trim_matches(space)
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>()
        .join("/");
    Ok(if path.is_empty() {
        workspace_directory()
    } else {
        path
    })
}

fn normalise_paths(paths: &[String]) -> Result<Vec<String>, String> {
    paths
        .iter()
        .map(|path| normalise_path(path))
        .collect::<Result<IndexSet<_>, _>>()
        .map(|paths| paths.into_iter().collect())
}

impl CompanyEntrypoint {
    /// Supported entrypoint kinds.
    pub const KINDS: &[&str] = &[
        "forecast",
        "close",
        "cash",
        "research",
        "report",
        "connector",
        "custom",
    ];

    fn validate(&mut self) -> Result<(), String> {
        check_source_id(&self.name).map_err(|_| "name must match '^[a-z][a-z0-9-]*$'")?;
        if !Self::KINDS.contains(&self.kind.as_str()) {
            return Err(format!("unknown entrypoint kind: {}", self.kind));
        }
        let description = self.description.trim_matches(space);
        if description.is_empty() {
            return Err("description must not be empty".into());
        }
        self.description = description.into();
        if self.command.is_empty() {
            return Err("command must contain at least one argument".into());
        }
        for arg in &mut self.command {
            let trimmed = arg.trim_matches(space);
            if trimmed.is_empty() {
                return Err("command arguments must not be empty".into());
            }
            *arg = trimmed.into();
        }
        self.working_directory = normalise_path(&self.working_directory)?;
        self.inputs = normalise_paths(&self.inputs)?;
        self.outputs = normalise_paths(&self.outputs)?;
        Ok(())
    }
}

#[derive(Deserialize)]
pub(crate) struct EntrypointRegistry {
    #[serde(default = "version_one", deserialize_with = "saved_version")]
    schema_version: i64,
    #[serde(default)]
    pub(crate) entrypoints: Vec<CompanyEntrypoint>,
}

impl Default for EntrypointRegistry {
    fn default() -> Self {
        Self {
            schema_version: version_one(),
            entrypoints: Vec::new(),
        }
    }
}

impl EntrypointRegistry {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let mut registry = parse_optional::<Self>(text)?;
        for entrypoint in &mut registry.entrypoints {
            entrypoint.validate()?;
        }
        Ok(registry)
    }

    pub(crate) fn register(
        &mut self,
        mut entrypoint: CompanyEntrypoint,
        overwrite: bool,
    ) -> Result<CompanyEntrypoint, String> {
        entrypoint.validate()?;
        if !overwrite
            && self
                .entrypoints
                .iter()
                .any(|item| item.name == entrypoint.name)
        {
            return Err(format!(
                "entrypoint already registered: {}",
                entrypoint.name
            ));
        }
        self.entrypoints.retain(|item| item.name != entrypoint.name);
        self.entrypoints.push(entrypoint.clone());
        self.entrypoints.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entrypoint)
    }

    pub(crate) fn yaml(&self) -> String {
        let mut yaml = registry_header(
            self.schema_version,
            "entrypoints",
            self.entrypoints.is_empty(),
        );
        for item in &self.entrypoints {
            writeln!(yaml, "- name: {}", scalar(&item.name)).expect("write to String");
            field(&mut yaml, "kind", &item.kind);
            field(&mut yaml, "description", &item.description);
            sequence(&mut yaml, "command", &item.command);
            field(&mut yaml, "working_directory", &item.working_directory);
            sequence(&mut yaml, "inputs", &item.inputs);
            sequence(&mut yaml, "outputs", &item.outputs);
        }
        yaml
    }
}
