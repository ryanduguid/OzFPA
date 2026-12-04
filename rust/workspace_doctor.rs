//! Read-only diagnostics for the records that a company workflow relies on.

use std::{collections::BTreeSet, path::Path};

use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};

use crate::{
    CompanyWorkspace,
    workspace_admin::{DIRECTORIES, MEMORY, print_error},
    workspace_learning::{finite_float, saved_record, snapshot_check},
    workspace_status::models,
    workspace_storage as storage,
};

/// One named check of an existing company workspace.
#[derive(Debug, Serialize)]
pub struct WorkspaceCheck {
    pub name: String,
    pub result: &'static str,
    pub details: String,
}

/// The ordered results of checking a company workspace.
#[derive(Debug, Serialize)]
pub struct WorkspaceReport {
    pub healthy: bool,
    pub checks: Vec<WorkspaceCheck>,
    pub error_count: usize,
    pub warning_count: usize,
}

impl WorkspaceReport {
    fn check(&mut self, name: impl Into<String>, run: impl FnOnce() -> Result<String, String>) {
        let (result, details) = match run() {
            Ok(details) => ("pass", details),
            Err(details) => {
                self.healthy = false;
                self.error_count += 1;
                ("error", details)
            }
        };
        self.checks.push(WorkspaceCheck {
            name: name.into(),
            result,
            details,
        });
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
enum Direction {
    #[default]
    Lower,
    Higher,
}

#[derive(Deserialize)]
struct Metric {
    name: String,
    #[serde(deserialize_with = "finite_float")]
    weight: f64,
    #[serde(default, rename = "direction")]
    _direction: Direction,
}

#[derive(Deserialize)]
#[serde(transparent)]
struct Finite(#[serde(deserialize_with = "finite_float")] f64);

#[derive(Deserialize)]
struct Objective {
    metrics: Vec<Metric>,
    #[serde(default)]
    hard_checks: Vec<String>,
    #[serde(default, deserialize_with = "finite_float")]
    min_improvement: f64,
    #[serde(default, deserialize_with = "finite_float")]
    complexity_penalty: f64,
    max_metric_regression: Option<Finite>,
}

fn objective_check(memory: &Dir, path: &Path) -> Result<String, String> {
    let text = storage::read(memory, &["research"], "objective.yaml")
        .map_err(print_error)?
        .ok_or_else(|| {
            format!(
                "research objective not found: {}",
                path.join("research/objective.yaml").display()
            )
        })?;
    let objective: Objective = saved_record(&text)?;
    if objective.metrics.is_empty() {
        return Err("research objective must include at least one metric".into());
    }
    if objective.metrics.iter().any(|metric| metric.weight <= 0.0)
        || objective.min_improvement < 0.0
        || objective.complexity_penalty < 0.0
        || objective
            .max_metric_regression
            .is_some_and(|limit| limit.0 <= 0.0)
    {
        return Err(
            "objective weights and regression limits must be positive and penalties non-negative"
                .into(),
        );
    }
    let mut names = BTreeSet::new();
    if !objective
        .metrics
        .iter()
        .all(|metric| names.insert(&metric.name))
    {
        return Err("objective metric names must be unique".into());
    }
    names.clear();
    if !objective.hard_checks.iter().all(|name| names.insert(name)) {
        return Err("hard check names must be unique".into());
    }
    Ok(format!(
        "{} metrics; {} hard checks",
        objective.metrics.len(),
        objective.hard_checks.len()
    ))
}

fn registry_check(
    memory: &Dir,
    path: &Path,
    folder: &str,
    file: &str,
    name: &str,
    count: impl FnOnce() -> Result<usize, String>,
) -> Result<String, String> {
    if !storage::has_file(memory, &[folder], file).map_err(print_error)? {
        return Err(format!(
            "{name} registry not found: {}",
            path.join(folder).join(file).display()
        ));
    }
    Ok(format!("{} registered {name}s", count()?))
}

/// Inspect a company workspace, collecting every reachable check without writing files.
pub fn diagnose_workspace(root: &Path) -> WorkspaceReport {
    let mut report = WorkspaceReport {
        healthy: true,
        checks: Vec::new(),
        error_count: 0,
        warning_count: 0,
    };
    let path = root.join(MEMORY);
    let workspace = match CompanyWorkspace::open(root) {
        Ok(Some(workspace)) => workspace,
        Ok(None) => {
            report.check("workspace", || {
                Err(format!("missing workspace: {}", path.display()))
            });
            return report;
        }
        Err(error) => {
            report.check("workspace", || Err(print_error(error)));
            return report;
        }
    };
    report.check("workspace", || Ok(path.display().to_string()));
    let memory = &workspace.storage().memory;
    for name in DIRECTORIES {
        report.check(format!("directory:{name}"), || {
            let details = path.join(name).display().to_string();
            match storage::folder(memory, &[name], false) {
                Ok(_) => Ok(details),
                Err(_) => Err(details),
            }
        });
    }
    report.check("intake", || {
        let intake = workspace.intake()?;
        Ok(format!(
            "{} facts; ready={}",
            intake.facts.len(),
            intake.round_summary().is_none()
        ))
    });
    report.check("research_objective", || objective_check(memory, &path));
    report.check("model_registry", || {
        let models = models(memory)?;
        let champion = models
            .champion
            .as_ref()
            .map_or("none", |model| model.model_id.as_str());
        Ok(format!(
            "champion={champion}; challengers={}",
            models.challengers.len()
        ))
    });
    report.check("entrypoint_registry", || {
        registry_check(
            memory,
            &path,
            "models",
            "entrypoints.yaml",
            "entrypoint",
            || Ok(workspace.entrypoints()?.len()),
        )
    });
    report.check("source_registry", || {
        registry_check(memory, &path, "sources", "registry.yaml", "source", || {
            Ok(workspace.sources()?.len())
        })
    });
    report.check("mapping_registry", || {
        registry_check(
            memory,
            &path,
            "mappings",
            "registry.yaml",
            "mapping",
            || Ok(workspace.mappings()?.len()),
        )
    });
    report.check("generated_connector_contracts", || {
        Ok(format!(
            "{} generated connector manifests",
            workspace.connectors()?.len()
        ))
    });
    report.check("corrections", || {
        Ok(format!("{} corrections", workspace.corrections()?.len()))
    });
    report.check("snapshots", || snapshot_check(memory));
    report
}
