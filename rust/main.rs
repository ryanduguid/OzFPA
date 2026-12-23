#![forbid(unsafe_code)]

mod cash13_export_cli;
mod cash_cli;
mod driver_cli;
mod output_manifest_cli;
mod portfolio_cli;
mod python_text;
mod registry_cli;
mod research_cli;
mod workspace_cli;
mod xero_files_cli;

use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

const USAGE: &str = "Usage: au-fpa-pack cash13 CONFIG.yaml [--scenarios SCENARIOS.yaml]
       au-fpa-pack cash13-workbook CONFIG.yaml OUTPUT.xlsx [--scenarios SCENARIOS.yaml] [--overwrite]
       au-fpa-pack cash13-decisions CONFIG.yaml --scenarios SCENARIOS.yaml
       au-fpa-pack opening-buffer CONFIG.yaml --floor AMOUNT
       au-fpa-pack manifest-write DIRECTORY [--unhashed RELATIVE_FILE]...
       au-fpa-pack manifest-verify DIRECTORY
       au-fpa-pack cash13-from-export [ROOT] --balance-sheet FILE --bank-account NAME --window-start DATE --out FILE [OPTIONS]
       au-fpa-pack xero-report FILE.csv [--tracking-comparison] [--gst-exclusive-control AMOUNT]
       au-fpa-pack hardcode-report FILE.xlsx [--sheet NAME] [--allowed NUMBERS]
       au-fpa-pack verify-structure FILE.xlsx
       au-fpa-pack xero-budget BUDGET.json ACCOUNTS.json [--controls FILE.json]
       au-fpa-pack xero-reimport COMPARISON.json
       au-fpa-pack mcp-serve [ROOT]
       au-fpa-pack inspect-data [ROOT] [--max-files COUNT]
       au-fpa-pack source-profile [ROOT] --file FILE
       au-fpa-pack init [ROOT] [--business-name NAME]
       au-fpa-pack status [ROOT]
       au-fpa-pack source-register [ROOT] --source-id ID --kind KIND --location PATH --entity NAME --currency CODE --extraction-method METHOD [OPTIONS]
       au-fpa-pack source-list [ROOT] [--kind KIND]
       au-fpa-pack mapping-register [ROOT] --source-id ID --source-value VALUE [OPTIONS]
       au-fpa-pack mapping-list [ROOT] [--source-id ID] [--status STATUS]
       au-fpa-pack intake-next [ROOT] [--limit COUNT]
       au-fpa-pack intake-record [ROOT] --key KEY --answer ANSWER --source-type TYPE [OPTIONS]
       au-fpa-pack entrypoint-register [ROOT] --name NAME --kind KIND --description TEXT --command-json JSON [OPTIONS]
       au-fpa-pack entrypoint-list [ROOT] [--kind KIND]
       au-fpa-pack correction-record [ROOT] --slug NAME --type TYPE --target TARGET --date DATE
       au-fpa-pack correction-list [ROOT] [--status STATUS]
       au-fpa-pack experiment-list [ROOT] [--status STATUS]
       au-fpa-pack experiment-record ROOT EXPERIMENT.yaml [--overwrite]
       au-fpa-pack research-objective ROOT [--replace FILE]
       au-fpa-pack research-evaluate ROOT EVIDENCE.yaml
       au-fpa-pack research-epoch-list ROOT
       au-fpa-pack research-epoch-record ROOT EPOCH.yaml [--overwrite]
       au-fpa-pack model-registry ROOT
       au-fpa-pack model-register ROOT VERSION.yaml
       au-fpa-pack model-promote ROOT EPOCH_ID APPROVAL.yaml
       au-fpa-pack snapshot-capture ROOT SLUG INPUT.yaml [--overwrite]
       au-fpa-pack snapshot-score ROOT SLUG ACTUALS.yaml [--overwrite]
       au-fpa-pack snapshot-recover SNAPSHOT.yaml
       au-fpa-pack snapshot-best ROOT
       au-fpa-pack portfolio-mine MANIFEST.yaml BUSINESS_TYPE [--min-support COUNT] [--dispersion-max VALUE]
       au-fpa-pack portfolio-validate MANIFEST.yaml BUSINESS_TYPE DRIVER [--tolerance VALUE]
       au-fpa-pack portfolio-skills MANIFEST.yaml BUSINESS_TYPE [--min-support COUNT]
       au-fpa-pack portfolio-library LIBRARY
       au-fpa-pack portfolio-approval-record LIBRARY APPROVAL.yaml
       au-fpa-pack portfolio-approval-load LIBRARY DIGEST
       au-fpa-pack portfolio-seed LIBRARY BUSINESS_TYPE CONFIG.yaml COMPANY_ROOT --seeded-at TIMESTAMP
       au-fpa-pack portfolio-withdraw LIBRARY DIGEST
       au-fpa-pack scorecard-render [ROOT]
       au-fpa-pack context-pack [ROOT] --task TASK [--category CATEGORY] [--limit COUNT]
       au-fpa-pack doctor [ROOT]
       au-fpa-pack onboarding-render [ROOT] --proposal-summary TEXT [OPTIONS]
       au-fpa-pack connector-scaffold [ROOT] --name NAME --source-id ID --description TEXT --auth-method METHOD --fixture CSV [OPTIONS]
       au-fpa-pack connector-list [ROOT] [--source-id ID]
       au-fpa-pack connector-validate [ROOT] --name NAME
       au-fpa-pack reconcile-source [ROOT] --source-id ID [--file PATH] [OPTIONS]
       au-fpa-pack cash-floor-bands CONFIG.yaml
       au-fpa-pack collections CONFIG.yaml
       au-fpa-pack invoice-cash INVOICES.json
       au-fpa-pack supplier-cash PLAN.json
       au-fpa-pack restricted-cash PLAN.json
       au-fpa-pack project-cash PACK
       au-fpa-pack quarter-close CASE.json [--archive NEW.zip]
       au-fpa-pack grant-cash WORKPAPER.json --workpaper-sha256 SHA256 --plan PLAN.json
       au-fpa-pack collection-profile CONFIG.yaml
       au-fpa-pack risk-week-actions CONFIG.yaml
       au-fpa-pack predicted-receipts CONFIG.yaml
       au-fpa-pack reforecast CONFIG.yaml
       au-fpa-pack weekly-actuals-score CONFIG.yaml
       au-fpa-pack score-forecast CONFIG.yaml
       au-fpa-pack monthly-actuals-score CONFIG.yaml
       au-fpa-pack schedules CONFIG.yaml
       au-fpa-pack payroll-forecast CONFIG.yaml
       au-fpa-pack role-withholding PAYS.json --calculator FILE --engine-version VERSION [--timeout SECONDS]
       au-fpa-pack settlement-events CONFIG.yaml
       au-fpa-pack monthly-settlement CONFIG.yaml
       au-fpa-pack weekly-settlement CONFIG.yaml
       au-fpa-pack monthly-gst CONFIG.yaml
       au-fpa-pack bas-schedule CONFIG.yaml
       au-fpa-pack gst-weekly-flows CONFIG.yaml
       au-fpa-pack payday-super-deadline CONFIG.yaml
       au-fpa-pack payg-instalment-schedule CONFIG.yaml
       au-fpa-pack fbt-schedule CONFIG.yaml
       au-fpa-pack fbt-weekly-flows CONFIG.yaml
       au-fpa-pack company-tax-schedule CONFIG.yaml
       au-fpa-pack individual-trust-tax-schedule CONFIG.yaml
       au-fpa-pack income-tax-payment CONFIG.yaml
       au-fpa-pack payment-plan-estimate CONFIG.yaml
       au-fpa-pack payment-plan-weekly-flows CONFIG.yaml
       au-fpa-pack forecast-review CONFIG.json
       au-fpa-pack figure-ties CONFIG.json
       au-fpa-pack model-assumptions CONFIG.yaml [--previous PREVIOUS.yaml]
       au-fpa-pack model-export CONFIG.yaml OUTPUT.xlsx [--overwrite]
       au-fpa-pack divest CONFIG.json
       au-fpa-pack net-debt-to-ebitda CONFIG.json
       au-fpa-pack price-volume-mix CONFIG.yaml
       au-fpa-pack revenue-bridge SERVICES.json
       au-fpa-pack fy-summary MONTHS.yaml [--by fy|half|quarter] [--require-complete]
       au-fpa-pack pl-csv FILE.csv
       au-fpa-pack reconcile CONFIG.yaml
       au-fpa-pack variance-summary CONFIG.yaml
       au-fpa-pack variance-summary --csv MODEL.csv ACTUAL.csv [--tolerance FRACTION]
       au-fpa-pack segment-pnl CONFIG.yaml
       au-fpa-pack segment-rollup CONFIG.yaml
       au-fpa-pack segment-channels CONFIG.yaml
       au-fpa-pack sku-profitability CONFIG.yaml
       au-fpa-pack asset-movement CONFIG.yaml
       au-fpa-pack depreciation-evidence EVIDENCE.json
       au-fpa-pack depreciation-schedule EVIDENCE.json CONFIG.yaml
       au-fpa-pack driver-snapshot rba|abs NAME FILE.csv RETRIEVED_DATE OUT_DIR [COLUMN=VALUE]...
       au-fpa-pack payments-by-month CONFIG.yaml
       au-fpa-pack tax-cashflow-overlay CONFIG.yaml
       au-fpa-pack tax-report CONFIG.yaml
       au-fpa-pack three-way CONFIG.yaml
       au-fpa-pack cashflow CONFIG.yaml [--delay FROM_MONTH TO_MONTH AMOUNT]";

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

type Report = Result<String, Box<dyn std::error::Error>>;

fn json(report: impl serde::Serialize) -> Report {
    Ok(serde_json::to_string(&report)?)
}

fn is_positional(arg: &std::ffi::OsStr, after_separator: bool) -> bool {
    after_separator || !arg.as_encoded_bytes().starts_with(b"-") || arg == "-"
}

// Python's integer arguments allow surrounding spaces and separators between digits.
fn integer_arg<T: std::str::FromStr>(text: &str) -> Option<T> {
    let value = text.trim();
    if !value.contains('_') {
        return value.parse().ok();
    }
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    if digits
        .split('_')
        .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    value.replace('_', "").parse().ok()
}

fn option<'a>(args: &'a [OsString], name: &str) -> Result<Option<&'a Path>, &'static str> {
    match args {
        [] => Ok(None),
        [flag, file] if flag == name => Ok(Some(Path::new(file))),
        _ => Err(USAGE),
    }
}

fn overwrite(args: &[OsString]) -> (&[OsString], bool) {
    match args {
        [flag, rest @ ..] | [rest @ .., flag] if flag == "--overwrite" => (rest, true),
        _ => (args, false),
    }
}

fn forecast(config: &Path, args: &[OsString]) -> Report {
    let alternatives = option(args, "--scenarios")?.map(read).transpose()?;
    json(au_fpa_pack::cash13(
        &read(config)?,
        alternatives.as_deref(),
    )?)
}

fn hardcode_report(args: &[OsString]) -> Report {
    const HELP: &str = "Usage: au-fpa-pack hardcode-report FILE.xlsx [--sheet NAME] [--allowed NUMBERS]\n\
        Inspect the Model sheet by default. Use a comma-separated list to replace the allowed formula constants (0,1,12,30,4e-15). An empty list flags every literal.";
    let Some((file, mut rest)) = args.split_first() else {
        return Err(HELP.into());
    };
    if file == "--help" || file == "-h" {
        return Ok(HELP.into());
    }
    let mut sheet = "Model";
    let mut allowed = None;
    while let [flag, value, tail @ ..] = rest {
        let text = value.to_str().ok_or(HELP)?;
        if flag == "--sheet" {
            sheet = text;
        } else if flag == "--allowed" {
            allowed = Some(if text.is_empty() {
                Vec::new()
            } else {
                text.split(',')
                    .map(|v| v.trim().parse::<f64>())
                    .collect::<Result<_, _>>()?
            });
        } else {
            return Err(HELP.into());
        }
        rest = tail;
    }
    if !rest.is_empty() {
        return Err(HELP.into());
    }
    let report = au_fpa_pack::hardcode_report(
        Path::new(file),
        sheet,
        allowed.as_deref().unwrap_or(au_fpa_pack::KERNEL_LITERALS),
    )?;
    Ok(serde_json::to_string(&report)?)
}

fn mcp_serve(args: &[OsString]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let requested = match args {
        [] => Path::new("."),
        [help] if help == "--help" || help == "-h" => {
            writeln!(io::stdout().lock(), "Usage: au-fpa-pack mcp-serve [ROOT]")?;
            return Ok(ExitCode::SUCCESS);
        }
        [path] => Path::new(path),
        _ => return Err("Usage: au-fpa-pack mcp-serve [ROOT]".into()),
    };
    let root = match requested.strip_prefix("~") {
        Ok(relative) => env::home_dir()
            .ok_or("could not find the home directory")?
            .join(relative),
        Err(_) => requested.to_owned(),
    };
    match au_fpa_pack::McpServer::open(&root) {
        Ok(server) => {
            server.serve(io::stdin().lock(), io::stdout().lock())?;
            Ok(ExitCode::SUCCESS)
        }
        Err(_) => {
            let resolved = fs::canonicalize(&root).or_else(|_| std::path::absolute(&root))?;
            let root = cash13_export_cli::receipt_path(&resolved, requested)?;
            let reply = serde_json::json!({
                "schema_version": 1,
                "command": "mcp-serve",
                "root": root,
                "ok": false,
                "error": {"type": "invalid_folder", "message": format!("server folder does not exist: {root}")},
            });
            let text = serde_json::to_string_pretty(&reply)?;
            writeln!(io::stdout().lock(), "{text}")?;
            Ok(ExitCode::FAILURE)
        }
    }
}

fn fy_summary(file: &Path, rest: &[OsString]) -> Report {
    let (rest, complete) = match rest {
        [flag, tail @ ..] if flag == "--require-complete" => (tail, true),
        [head @ .., flag] if flag == "--require-complete" => (head, true),
        _ => (rest, false),
    };
    let by = match rest {
        [] => "fy",
        [flag, value] if flag == "--by" => value.to_str().ok_or(USAGE)?,
        _ => return Err(USAGE.into()),
    };
    let summarise = if complete {
        au_fpa_pack::complete_fy_summary_from_config
    } else {
        au_fpa_pack::fy_summary_from_config
    };

    json(summarise(&read(file)?, by)?)
}

fn csv_variance(model: &Path, actual: &Path, rest: &[OsString]) -> Report {
    let tolerance = match rest {
        [] => 0.01,
        [option, value] if option == "--tolerance" => {
            python_text::parse_float(value.to_str().ok_or(USAGE)?)
                .ok_or("tolerance must be a number")?
        }
        _ => return Err(USAGE.into()),
    };

    json(au_fpa_pack::variance_summary(
        &au_fpa_pack::read_pl_csv(model)?,
        &au_fpa_pack::read_pl_csv(actual)?,
        tolerance,
    )?)
}

// Each calculation has its own serialisable result type. Expand the common
// read, calculate and encode steps so borrowed reports can use the same route.
macro_rules! calculations {
    ($command:ident, $file:ident; $($name:literal => $model:ident),+ $(,)?) => {
        match $command {
            $($name => json(au_fpa_pack::$model(&read($file)?)?),)+
            _ => Err(USAGE.into()),
        }
    };
}

fn config_report(command: &str, file: &Path) -> Report {
    calculations! { command, file;
        "cashflow" => cashflow_from_config,
        "schedules" => schedules_from_config,
        "bas-schedule" => bas_schedule,
        "monthly-gst" => monthly_gst,
        "gst-weekly-flows" => gst_weekly_flows,
        "payday-super-deadline" => payday_super_deadline,
        "payg-instalment-schedule" => payg_instalment_schedule,
        "fbt-schedule" => fbt_schedule,
        "fbt-weekly-flows" => fbt_weekly_flows,
        "company-tax-schedule" => company_tax_schedule,
        "individual-trust-tax-schedule" => individual_trust_tax_schedule,
        "income-tax-payment" => income_tax_payment,
        "payment-plan-estimate" => payment_plan_estimate,
        "payment-plan-weekly-flows" => payment_plan_weekly_flows,
        "forecast-review" => review_forecast,
        "divest" => divest,
        "net-debt-to-ebitda" => net_debt_to_ebitda,
        "price-volume-mix" => price_volume_mix,
        "revenue-bridge" => revenue_bridge,
        "reconcile" => reconcile_from_config,
        "variance-summary" => variance_summary_from_config,
        "segment-pnl" => segment_pnl_from_config,
        "segment-rollup" => segment_rollup_from_config,
        "segment-channels" => segment_channels_from_config,
        "sku-profitability" => sku_profitability_from_config,
        "asset-movement" => asset_movement,
        "payments-by-month" => payments_by_month,
        "tax-cashflow-overlay" => build_tax_cashflow_overlay,
        "tax-report" => tax_report,
        "three-way" => three_way_from_config,
        "payroll-forecast" => payroll_forecast_from_config,
        "settlement-events" => settlement_events_from_config,
        "monthly-settlement" => monthly_settlement,
        "weekly-settlement" => settlement_weekly_flows,
        "collections" => collections,
        "invoice-cash" => invoice_cash,
        "supplier-cash" => supplier_cash,
        "restricted-cash" => restricted_cash,
        "collection-profile" => collection_profile_from_history,
        "risk-week-actions" => risk_week_actions,
        "predicted-receipts" => predicted_receipts,
        "weekly-actuals-score" => weekly_actuals_score,
        "score-forecast" => score_forecast_from_config,
        "monthly-actuals-score" => monthly_actuals_score,
        "reforecast" => reforecast_from_actuals,
        "cash-floor-bands" => cash_floor_bands,
    }
}

fn file_report(command: &str, args: &[OsString]) -> Report {
    match (command, args) {
        (cmd, _) if cash_cli::supports(cmd) => cash_cli::run(cmd, args),
        ("verify-structure", [file]) => json(au_fpa_pack::verify_structure(file.as_ref())?),
        ("model-assumptions", [config, rest @ ..]) => {
            let previous = option(rest, "--previous")?.map(read).transpose()?;
            json(au_fpa_pack::model_assumptions(
                &read(config.as_ref())?,
                previous.as_deref(),
            )?)
        }
        ("model-export", [config, output, rest @ ..]) => match overwrite(rest) {
            ([], replace) => json(au_fpa_pack::model_export(config, output, replace)?),
            _ => Err(USAGE.into()),
        },
        ("driver-snapshot", _) => driver_cli::run(args),
        _ => calculation(command, args),
    }
}

fn delay(
    config: &Path,
    from: &std::ffi::OsStr,
    to: &std::ffi::OsStr,
    value: &std::ffi::OsStr,
) -> Report {
    let rows = au_fpa_pack::cashflow_from_config(&read(config)?)?;
    json(au_fpa_pack::apply_receipt_delay(
        &rows,
        from.to_str().ok_or(USAGE)?,
        to.to_str().ok_or(USAGE)?,
        value.to_str().ok_or(USAGE)?.parse()?,
    )?)
}

fn depreciation(evidence: &Path, config: &Path) -> Report {
    let evidence = au_fpa_pack::load_depreciation_evidence(evidence)?;
    json(au_fpa_pack::depreciation_schedule(
        &evidence,
        &read(config)?,
    )?)
}

fn calculation(command: &str, args: &[OsString]) -> Report {
    match (command, args) {
        ("cash13", [config, rest @ ..]) => forecast(config.as_ref(), rest),
        ("cashflow", [config, flag, from, to, value]) if flag == "--delay" => {
            delay(config.as_ref(), from, to, value)
        }
        ("fy-summary", [file, rest @ ..]) => fy_summary(file.as_ref(), rest),
        ("variance-summary", [flag, model, actual, rest @ ..]) if flag == "--csv" => {
            csv_variance(model.as_ref(), actual.as_ref(), rest)
        }
        ("pl-csv", [file]) => json(au_fpa_pack::read_pl_csv(file.as_ref())?),
        ("depreciation-evidence", [file]) => {
            json(au_fpa_pack::load_depreciation_evidence(file.as_ref())?)
        }
        ("depreciation-schedule", [evidence, config]) => {
            depreciation(evidence.as_ref(), config.as_ref())
        }
        (_, [config]) => config_report(command, config.as_ref()),
        _ => Err(USAGE.into()),
    }
}

fn role_withholding(args: &[OsString]) -> Report {
    let [file, calculator, executable, engine, version, tail @ ..] = args else {
        return Err(USAGE.into());
    };
    if calculator != "--calculator" || engine != "--engine-version" {
        return Err(USAGE.into());
    }
    let timeout = match tail {
        [] => 10.0,
        [flag, value] if flag == "--timeout" => value.to_str().ok_or(USAGE)?.parse()?,
        _ => return Err(USAGE.into()),
    };
    json(au_fpa_pack::calculate_role_withholding(
        &read(file.as_ref())?,
        executable.as_ref(),
        version.to_str().ok_or(USAGE)?,
        std::time::Duration::try_from_secs_f64(timeout)?,
    )?)
}

fn report(command: &str, args: &[OsString]) -> Report {
    match command {
        "--help" | "-h" if args.is_empty() => Ok(USAGE.into()),
        "--version" if args.is_empty() => {
            Ok(concat!("au-fpa-pack ", env!("CARGO_PKG_VERSION")).into())
        }
        "xero-report" => xero_files_cli::report(args),
        "xero-budget" => xero_files_cli::budget(args),
        "xero-reimport" => xero_files_cli::reimport(args),
        "role-withholding" => role_withholding(args),
        "hardcode-report" => hardcode_report(args),
        cmd if research_cli::supports(cmd) => research_cli::run(cmd, args),
        cmd if portfolio_cli::supports(cmd) => portfolio_cli::run(cmd, args),
        _ => file_report(command, args),
    }
}

fn figure_ties(args: &[OsString]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let [file] = args else {
        return Err(USAGE.into());
    };
    let problems = au_fpa_pack::figure_ties(&read(file.as_ref())?)?;
    writeln!(io::stdout().lock(), "{}", json(&problems)?)?;
    Ok(ExitCode::from(u8::from(!problems.is_empty())))
}

fn run() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mut input = env::args_os().skip(1);
    let name = input.next().ok_or(USAGE)?;
    let command = name.to_str().ok_or(USAGE)?;
    let args: Vec<_> = input.collect();
    let args = args.as_slice();
    match command {
        "cash13-from-export" => return cash13_export_cli::run(args),
        "manifest-write" | "manifest-verify" => {
            return output_manifest_cli::run(command == "manifest-write", args);
        }
        "mcp-serve" => return mcp_serve(args),
        "inspect-data" | "source-profile" => {
            return workspace_cli::run(command == "inspect-data", args);
        }
        cmd if registry_cli::supports(cmd) => return registry_cli::run(cmd, args),
        "figure-ties" => return figure_ties(args),
        _ => {}
    }
    let output = report(command, args)?;
    writeln!(io::stdout().lock(), "{output}")?;
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run() {
        Ok(status) => status,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}
