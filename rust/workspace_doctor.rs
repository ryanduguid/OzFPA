//! Read-only diagnostics for the records that a company workflow relies on.

use std::path::Path;

use cap_std::fs::Dir;
use serde::Serialize;

use crate::{
    CompanyWorkspace,
    model_registry::read_registry,
    workspace_admin::{DIRECTORIES, MEMORY, print_error},
    workspace_learning::snapshot_check,
    workspace_research::read_objective,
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

fn objective_check(memory: &Dir, path: &Path) -> Result<String, String> {
    let objective = read_objective(memory, path)?;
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

fn check_registries(report: &mut WorkspaceReport, workspace: &CompanyWorkspace, path: &Path) {
    let memory = &workspace.storage().memory;
    report.check("model_registry", || {
        let models = read_registry(memory)?;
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
            path,
            "models",
            "entrypoints.yaml",
            "entrypoint",
            || Ok(workspace.entrypoints()?.len()),
        )
    });
    report.check("source_registry", || {
        registry_check(memory, path, "sources", "registry.yaml", "source", || {
            Ok(workspace.sources()?.len())
        })
    });
    report.check("mapping_registry", || {
        registry_check(memory, path, "mappings", "registry.yaml", "mapping", || {
            Ok(workspace.mappings()?.len())
        })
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
    check_registries(&mut report, &workspace, &path);
    report
}
