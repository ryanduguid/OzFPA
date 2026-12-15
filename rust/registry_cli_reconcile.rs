use std::{
    error::Error,
    path::{Path, PathBuf},
    process::ExitCode,
};

use au_fpa_pack::{
    AccountColumns, CompanyWorkspace, ConnectorScaffold, MappingRule, ReconciliationControls,
    flat_actuals_table, reconcile_account_table,
};
use serde_json::{Value, json};

use crate::{
    cash13_export_cli::receipt_path,
    workspace_cli::{expand_user, reply, reply_with_failure_data, resolved},
};

use super::{
    CONNECTOR_VALIDATE, RECONCILE,
    args::{Arguments, expected_totals},
    next_command,
};

fn run_reconciliation(
    path: &Path,
    source_id: &str,
    mappings: &[MappingRule],
    columns: AccountColumns<'_>,
    controls: ReconciliationControls<'_>,
    mode: (Option<&str>, Option<&str>, bool),
) -> Result<(bool, Value), (&'static str, String)> {
    let (period, expected, allow_unmapped) = mode;
    let failed = |error| ("reconciliation_failed", error);
    let (passed, data) = if let Some(period) = period {
        controls.validate_tolerances().map_err(failed)?;
        let mut data =
            flat_actuals_table(path, source_id, mappings, columns, period).map_err(failed)?;
        if allow_unmapped {
            data.passed = data.coverage.duplicates.is_empty() && data.missing_periods.is_empty();
        }
        (data.passed, serde_json::to_value(data))
    } else {
        let expected = expected.map(expected_totals).transpose().map_err(failed)?;
        let mut data = reconcile_account_table(
            path,
            source_id,
            mappings,
            columns,
            ReconciliationControls {
                expected: expected.as_ref(),
                ..controls
            },
        )
        .map_err(failed)?;
        if allow_unmapped && data.coverage.duplicates.is_empty() {
            data.passed = data.variances.values().all(|line| line.within_tolerance);
        }
        data.passed &= data.expected_provided;
        (data.passed, serde_json::to_value(data))
    };
    Ok((passed, data.map_err(|error| failed(error.to_string()))?))
}

fn resolve_reconcile_path(
    root: &Path,
    workspace: &CompanyWorkspace,
    source_id: &str,
    file_override: Option<&str>,
) -> Result<(PathBuf, String), (&'static str, String)> {
    let failed = |error| ("reconciliation_failed", error);
    let source = workspace
        .sources()
        .map_err(failed)?
        .into_iter()
        .find(|record| record.source_id == source_id)
        .ok_or_else(|| {
            (
                "source_not_found",
                format!("source is not registered: {source_id}"),
            )
        })?;
    let requested = expand_user(Path::new(
        file_override
            .filter(|path| !path.is_empty())
            .unwrap_or(&source.location),
    ));
    let path = resolved(&root.join(&requested)).map_err(|error| failed(error.to_string()))?;
    let path_text = receipt_path(&path, &requested).map_err(failed)?;
    Ok((path, path_text))
}

fn reconcile_source_inner(
    root: &Path,
    workspace: &CompanyWorkspace,
    args: &Arguments,
    controls: ReconciliationControls<'_>,
    period: Option<&str>,
) -> Result<(bool, Value), (&'static str, String)> {
    let value = |key| args.flags.get(key).map(String::as_str);
    let failed = |error| ("reconciliation_failed", error);
    let source_id = value("--source-id").unwrap_or_default();
    let (path, path_text) = resolve_reconcile_path(root, workspace, source_id, value("--file"))?;
    let defaults = AccountColumns::default();
    let columns = AccountColumns {
        account: value("--account-column").unwrap_or(defaults.account),
        amount: value("--amount-column").unwrap_or(defaults.amount),
    };
    let expected = value("--expected-json");
    if period.is_some() && expected.is_some() {
        return Err(failed(
            "--period-column takes no --expected-json; reconcile one month's table against its totals"
                .into(),
        ));
    }
    let mappings = workspace.mappings().map_err(failed)?;
    let (passed, mut data) = run_reconciliation(
        &path,
        source_id,
        &mappings,
        columns,
        controls,
        (
            period,
            expected,
            args.flags.contains_key("--allow-unmapped"),
        ),
    )?;
    data["path"] = json!(path_text);
    Ok((passed, data))
}

pub(super) fn reconcile_source(
    root: &Path,
    root_text: &str,
    workspace: &CompanyWorkspace,
    args: Arguments,
    controls: ReconciliationControls<'_>,
) -> Result<ExitCode, Box<dyn Error>> {
    let period = args
        .flags
        .get("--period-column")
        .map(String::as_str)
        .filter(|value| !value.is_empty());
    match reconcile_source_inner(root, workspace, &args, controls, period) {
        Ok((true, data)) => reply(RECONCILE, root_text, Ok(data)),
        Ok((false, data)) => {
            let message = if period.is_some() {
                "flat table contains duplicate account months, unmapped accounts or missing months"
            } else {
                "source lacks expected totals or contains duplicates, unmapped values, or out-of-tolerance totals"
            };
            reply_with_failure_data(
                RECONCILE,
                root_text,
                Err(("reconciliation_failed", message.into())),
                Some(data),
            )
        }
        Err(error) => reply(RECONCILE, root_text, Err(error)),
    }
}

pub(super) fn scaffold_connector(
    workspace: &CompanyWorkspace,
    memory: &Path,
    args: &Arguments,
) -> Result<Value, String> {
    let root = memory.parent().expect("workspace root");
    let fixture = expand_user(Path::new(&args.flags["--fixture"]));
    let path = resolved(&root.join(&fixture)).map_err(|error| error.to_string())?;
    let display = receipt_path(&path, &fixture)?;
    let defaults = AccountColumns::default();
    let name = &args.flags["--name"];
    let result = workspace.scaffold_connector(ConnectorScaffold {
        name,
        source_id: &args.flags["--source-id"],
        description: &args.flags["--description"],
        auth_method: &args.flags["--auth-method"],
        fixture: &path,
        columns: AccountColumns {
            account: args
                .flags
                .get("--account-column")
                .map_or(defaults.account, String::as_str),
            amount: args
                .flags
                .get("--amount-column")
                .map_or(defaults.amount, String::as_str),
        },
        overwrite: args.flags.contains_key("--overwrite"),
    })?;
    let mut data = serde_json::to_value(result).map_err(|error| error.to_string())?;
    data["bundle_path"] = json!(root.join("connectors").join("generated").join(name));
    data["fixture_reconciliation"]["path"] = json!(display);
    data["next_command"] = json!(format!(
        "{} --name {name}",
        next_command(CONNECTOR_VALIDATE, &root.to_string_lossy())
    ));
    Ok(data)
}

pub(super) fn validate_connector(
    workspace: &CompanyWorkspace,
    root: &str,
    name: &str,
) -> Result<ExitCode, Box<dyn Error>> {
    let failure = |error| ("connector_validation_failed", error);
    let result = workspace.validate_connector(name).and_then(|result| {
        let passed = result.passed;
        let path = receipt_path(&result.reconciliation.path, Path::new(root))?;
        let mut data = serde_json::to_value(result).map_err(|error| error.to_string())?;
        data["reconciliation"]["path"] = json!(path);
        Ok((passed, data))
    });
    match result {
        Ok((true, data)) => reply(CONNECTOR_VALIDATE, root, Ok(data)),
        Ok((false, data)) => reply_with_failure_data(
            CONNECTOR_VALIDATE,
            root,
            Err(failure(
                "connector fixture output failed reconciliation".into(),
            )),
            Some(data),
        ),
        Err(error) => reply(CONNECTOR_VALIDATE, root, Err(failure(error))),
    }
}
