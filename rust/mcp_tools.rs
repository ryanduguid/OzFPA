//! Run the MCP tools with the same forecast, workbook and variance engines as the CLI.

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

use indexmap::IndexMap;
use rust_xlsxwriter::Workbook;
use same_file::Handle;
use serde_json::{Value, json, value::RawValue};

use crate::{
    Cash13ExportOptions, Cash13Runway, Cash13TaxExport, Cash13TaxOptions, Config,
    cash13_exports::{Supplements, from_exports},
    cash13_from_config,
    cash13_workbook::build_workbook,
    inputs::parse,
    mcp::{Fields, integer, object, string},
    mcp_workspace::Workspace,
    python_text::{iso_date, quote},
    variance_summary,
    workbook_output::{already_exists, check_archive, publish_error},
    xero_csv::file_error,
};

pub(crate) fn run(workspace: &Workspace, tool: &str, args: &Fields<'_>) -> Result<Value, String> {
    match tool {
        "cash13_workbook" => workbook(workspace, args),
        "variance_summary" => variance(args),
        _ => Err(format!("no handler for tool {}", quote(tool))),
    }
}

fn number(value: &RawValue, invalid: impl FnOnce() -> String) -> Result<f64, String> {
    let amount = value.get().parse::<f64>().map_err(|_| invalid())?;
    if !amount.is_finite() {
        return Err("int too large to convert to float".into());
    }
    Ok(amount)
}

fn amounts(args: &Fields<'_>, key: &str) -> Result<IndexMap<String, f64>, String> {
    let lines = args
        .get(key)
        .and_then(|value| object(value))
        .ok_or_else(|| format!("{key} must be an object of line name to amount"))?;
    lines
        .into_iter()
        .map(|(line, value)| {
            let amount = number(value, || {
                format!("{key} line {} must be a number", quote(&line))
            })?;
            Ok((line, amount))
        })
        .collect()
}

fn variance(args: &Fields<'_>) -> Result<Value, String> {
    let invalid = || "tolerance must be a finite number, not negative".to_owned();
    let tolerance = args
        .get("tolerance")
        .map(|value| number(value, invalid))
        .transpose()?
        .unwrap_or(0.01);
    if tolerance < 0.0 {
        return Err(invalid());
    }
    let model = amounts(args, "model")?;
    let actual = amounts(args, "actual")?;
    let summary = variance_summary(&model, &actual, tolerance)?;
    serde_json::to_value(summary).map_err(|error| error.to_string())
}

type Protected = Vec<(Handle, &'static str)>;

fn read(
    workspace: &Workspace,
    path: &Path,
    protected: &mut Protected,
    message: &'static str,
) -> io::Result<String> {
    let (text, handle) = workspace.read(path)?;
    protected.push((handle, message));
    Ok(text)
}

fn account_names(args: &Fields<'_>, key: &str, required: bool) -> Result<Vec<String>, String> {
    let names = match args.get(key) {
        None => Some(Vec::new()),
        Some(value) => serde_json::from_str::<Vec<String>>(value.get()).ok(),
    };
    names
        .filter(|names| {
            (!required || !names.is_empty()) && names.iter().all(|name| !name.is_empty())
        })
        .ok_or_else(|| format!("export.{key} must be a list of account codes or names"))
}

fn tax_option<T: serde::de::DeserializeOwned + Default>(
    export: &Fields<'_>,
    key: &str,
) -> Result<T, String> {
    match export.get(key) {
        None => Ok(T::default()),
        Some(value) if value.get().starts_with('"') || matches!(value.get(), "true" | "false") => {
            serde_json::from_str(value.get()).map_err(|err| format!("export.{key}: {err}"))
        }
        Some(_) => Err(format!("export.{key}: invalid value")),
    }
}

fn schedule_list<T: serde::de::DeserializeOwned>(
    export: &Fields<'_>,
    key: &str,
) -> Result<Option<Vec<T>>, String> {
    export
        .get(key)
        .map(|v| {
            let invalid = || format!("export.{key} must be a list of schedule objects");
            let items: Vec<&RawValue> = serde_json::from_str(v.get()).map_err(|_| invalid())?;
            items
                .into_iter()
                .map(|item| {
                    if !item.get().starts_with('{') {
                        return Err(invalid());
                    }
                    serde_json::from_str(item.get()).map_err(|e| format!("export.{key}: {e}"))
                })
                .collect()
        })
        .transpose()
}

fn check_export_keys(export: &Fields<'_>) -> Result<(), String> {
    let mut unknown: Vec<_> = export
        .keys()
        .filter(|key| {
            !matches!(
                key.as_str(),
                "balance_sheet"
                    | "balance_sheet_date"
                    | "bank_accounts"
                    | "window_start"
                    | "receivables"
                    | "payables"
                    | "receivables_accounts"
                    | "payables_accounts"
                    | "paid_invoices"
                    | "paid_receipts"
                    | "payroll"
                    | "loans"
                    | "bas_accounts"
                    | "bas_cycle"
                    | "lodgment_channel"
                    | "december_agent_date"
                    | "paygw_accounts"
                    | "paygw_withholder"
                    | "deferred_bas_payer"
                    | "weeks"
            )
        })
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Err(format!(
            "export has unknown keys: [{}]",
            unknown
                .into_iter()
                .map(quote)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Ok(())
}

pub(crate) fn check_export_config(workspace: &Workspace, config: &Path) -> Result<(), String> {
    if workspace
        .exists(config)
        .map_err(|error| file_error(config, error))?
    {
        return Err(format!(
            "config already exists: {}",
            config
                .file_name()
                .unwrap_or(config.as_os_str())
                .to_string_lossy()
        ));
    }
    if !config
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"))
    {
        return Err("the config must be written to a .yaml or .yml file".into());
    }
    Ok(())
}

fn export_tax_options(export: &Fields<'_>) -> Result<Cash13TaxOptions, String> {
    Ok(Cash13TaxOptions {
        bas_cycle: tax_option(export, "bas_cycle")?,
        lodgment_channel: tax_option(export, "lodgment_channel")?,
        december_agent_date: tax_option(export, "december_agent_date")?,
        paygw_accounts: account_names(export, "paygw_accounts", false)?,
        paygw_withholder: tax_option(export, "paygw_withholder")
            .map_err(|_| "export.paygw_withholder must be small or medium")?,
        deferred_bas_payer: tax_option(export, "deferred_bas_payer")?,
    })
}

struct ExportPaths {
    balance_sheet: PathBuf,
    receivables: Option<PathBuf>,
    payables: Option<PathBuf>,
    paid_invoices: Option<PathBuf>,
    paid_receipts: Option<PathBuf>,
}

fn export_paths(
    workspace: &Workspace,
    export: &Fields<'_>,
    out: &Path,
) -> Result<ExportPaths, String> {
    let input = |key: &str| {
        export
            .get(key)
            .map(|value| workspace.path(Some(value), &format!("export.{key}")))
            .transpose()
    };
    let paths = ExportPaths {
        balance_sheet: workspace
            .path(export.get("balance_sheet").copied(), "export.balance_sheet")?,
        receivables: input("receivables")?,
        payables: input("payables")?,
        paid_invoices: input("paid_invoices")?,
        paid_receipts: input("paid_receipts")?,
    };
    if [
        Some(paths.balance_sheet.as_path()),
        paths.receivables.as_deref(),
        paths.payables.as_deref(),
        paths.paid_invoices.as_deref(),
        paths.paid_receipts.as_deref(),
    ]
    .contains(&Some(out))
    {
        return Err("out must not overwrite an export file".into());
    }
    Ok(paths)
}

fn export_window(
    export: &Fields<'_>,
) -> Result<(jiff::civil::Date, Option<jiff::civil::Date>, usize), String> {
    let date = |key: &str| {
        string(export.get(key).copied())
            .as_deref()
            .and_then(iso_date)
            .ok_or_else(|| format!("export.{key} must be a YYYY-MM-DD date"))
    };
    let window_start = date("window_start")?;
    let balance_sheet_date = export
        .contains_key("balance_sheet_date")
        .then(|| date("balance_sheet_date"))
        .transpose()?;
    let weeks = match export.get("weeks") {
        None => 13,
        Some(value) if integer(value.get()) => value.get().parse().unwrap_or(0),
        _ => return Err("export.weeks must be a whole number".into()),
    };
    Ok((window_start, balance_sheet_date, weeks))
}

fn derive(
    workspace: &Workspace,
    config: &Path,
    out: &Path,
    export: &RawValue,
    protected: &mut Protected,
) -> Result<Cash13TaxExport, String> {
    let export = object(export).ok_or("export must be an object")?;
    check_export_keys(&export)?;
    check_export_config(workspace, config)?;
    let (window_start, balance_sheet_date, weeks) = export_window(&export)?;
    let paths = export_paths(workspace, &export, out)?;
    let bank = account_names(&export, "bank_accounts", true)?;
    let bas = account_names(&export, "bas_accounts", false)?;
    let tax = export_tax_options(&export)?;
    let options = Cash13ExportOptions {
        balance_sheet: &paths.balance_sheet,
        balance_sheet_date,
        bank_accounts: &bank.iter().map(String::as_str).collect::<Vec<_>>(),
        window_start,
        receivables: paths.receivables.as_deref(),
        payables: paths.payables.as_deref(),
        bas_accounts: &bas.iter().map(String::as_str).collect::<Vec<_>>(),
        weeks,
    };
    let extra = Supplements {
        paid_invoices: paths.paid_invoices.as_deref(),
        paid_receipts: paths.paid_receipts.as_deref(),
        receivables_accounts: account_names(&export, "receivables_accounts", false)?,
        payables_accounts: account_names(&export, "payables_accounts", false)?,
        payroll: schedule_list(&export, "payroll")?,
        loans: schedule_list(&export, "loans")?,
    };
    from_exports(options, &tax, extra, |path| {
        read(
            workspace,
            path,
            protected,
            "out must not overwrite an export file",
        )
    })
}

pub(crate) enum Source {
    Saved(Box<Config>),
    Derived(Box<Cash13TaxExport>),
}

fn write_workbook_outputs(
    workspace: &Workspace,
    out: &Path,
    config_path: &Path,
    source: Source,
    mut xlsx: Workbook,
    protected: &Protected,
    overwrite: bool,
) -> Result<(), String> {
    let stage = workspace
        .stage(out)
        .map_err(|error| file_error(out, error))?;
    let mut file = stage.open().map_err(|error| file_error(out, error))?;
    xlsx.save_to_writer(&mut file).map_err(|e| e.to_string())?;
    check_archive(&mut file, xlsx.worksheets().len()).map_err(|error| error.to_string())?;
    drop(file);
    stage
        .check_inputs(protected)
        .map_err(|error| file_error(out, error))?;
    let publish = || {
        #[cfg(windows)]
        if !overwrite {
            // A hard link can block a later replacement on Windows.
            return stage
                .publish_at(&workspace.folder(out), false)
                .map(drop)
                .map_err(|error| publish_error(out, "overwrite: true", error));
        }
        stage
            .publish(overwrite)
            .map_err(|error| publish_error(out, "overwrite: true", error))
    };
    if let Source::Derived(export) = source {
        // Refuse before writing the configuration; `publish` checks again.
        if !overwrite && workspace.exists(out).unwrap_or(false) {
            return Err(already_exists(out, "overwrite: true"));
        }
        let yaml = export.yaml()?;
        let err = |e| file_error(config_path, e);
        let config = workspace.stage(config_path).map_err(err)?;
        let mut out_cfg = config.open().map_err(err)?;
        out_cfg.write_all(yaml.as_bytes()).map_err(err)?;
        config.install_new(&workspace.folder(config_path), config_path, publish)
    } else {
        publish()
    }
}

pub(crate) fn workbook_summary(
    out: &Path,
    forecast: &crate::Forecast,
    source: &Source,
    has_scenarios: bool,
) -> Result<Value, String> {
    let base = &forecast.scenarios[0];
    let workbook_path = out
        .iter()
        .map(|part| part.to_str().ok_or("out must be a UTF-8 path"))
        .collect::<Result<Vec<_>, _>>()?
        .join("/");
    let mut result = json!({
        "workbook": workbook_path,
        "weeks": forecast.weekly.len(),
        "closing_cash": base.ending_cash,
        "runway": Cash13Runway::from(base),
    });
    if let Source::Derived(export) = source {
        result["derived"] =
            serde_json::to_value(export.full_receipt()).map_err(|error| error.to_string())?;
    }
    if has_scenarios {
        result["scenarios"] =
            serde_json::to_value(&forecast.scenarios).map_err(|error| error.to_string())?;
    }
    if !forecast.notes.is_empty() {
        result["notes"] = json!(forecast.notes);
    }
    Ok(result)
}

fn workbook_paths(
    workspace: &Workspace,
    args: &Fields<'_>,
) -> Result<(PathBuf, PathBuf, Option<PathBuf>), String> {
    let config_path = workspace.path(args.get("config").copied(), "config")?;
    let out = workspace.path(args.get("out").copied(), "out")?;
    if !out
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx"))
    {
        return Err("out must name an .xlsx file".into());
    }
    if out == config_path {
        return Err("out must not overwrite the configuration".into());
    }
    let scenarios_path = args
        .get("scenarios")
        .map(|value| workspace.path(Some(value), "scenarios"))
        .transpose()?;
    if scenarios_path.as_deref() == Some(&out) {
        return Err("out must not overwrite the scenarios file".into());
    }
    Ok((config_path, out, scenarios_path))
}

fn workbook(workspace: &Workspace, args: &Fields<'_>) -> Result<Value, String> {
    let (config_path, out, scenarios_path) = workbook_paths(workspace, args)?;
    let overwrite = match args.get("overwrite").map(|value| value.get()) {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => return Err("overwrite must be a boolean".into()),
    };
    let config_message = "out must not overwrite the configuration";
    let scenarios_message = "out must not overwrite the scenarios file";
    let mut protected = Vec::new();
    let source = match args.get("export") {
        Some(value) => Source::Derived(Box::new(derive(
            workspace,
            &config_path,
            &out,
            value,
            &mut protected,
        )?)),
        None => {
            let yaml = read(workspace, &config_path, &mut protected, config_message)
                .map_err(|error| file_error(&config_path, error))?;
            Source::Saved(Box::new(
                parse(&yaml).map_err(|error| format!("forecast: {error}"))?,
            ))
        }
    };
    let config = match &source {
        Source::Saved(config) => config,
        Source::Derived(export) => export.config(),
    };
    let scenarios = scenarios_path
        .as_deref()
        .map(|path| {
            read(workspace, path, &mut protected, scenarios_message)
                .map_err(|error| file_error(path, error))
        })
        .transpose()?;
    let forecast = cash13_from_config(config, scenarios.as_deref())?;
    let has_scenarios = scenarios.is_some();
    let result = workbook_summary(&out, &forecast, &source, has_scenarios)?;
    let xlsx = build_workbook(&forecast, config, has_scenarios).map_err(|e| e.to_string())?;
    write_workbook_outputs(
        workspace,
        &out,
        &config_path,
        source,
        xlsx,
        &protected,
        overwrite,
    )?;
    Ok(result)
}
