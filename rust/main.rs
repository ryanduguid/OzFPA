#![forbid(unsafe_code)]

mod cash13_export_cli;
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
       au-fpa-pack cash13-workbook CONFIG.yaml OUTPUT.xlsx [--scenarios SCENARIOS.yaml]
       au-fpa-pack manifest-write DIRECTORY [--unhashed RELATIVE_FILE]...
       au-fpa-pack manifest-verify DIRECTORY
       au-fpa-pack cash13-from-export [ROOT] --balance-sheet FILE --bank-account NAME --window-start DATE --out FILE [OPTIONS]
       au-fpa-pack xero-report FILE.csv [--tracking-comparison]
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
       au-fpa-pack collection-profile CONFIG.yaml
       au-fpa-pack risk-week-actions CONFIG.yaml
       au-fpa-pack predicted-receipts CONFIG.yaml
       au-fpa-pack reforecast CONFIG.yaml
       au-fpa-pack weekly-actuals-score CONFIG.yaml
       au-fpa-pack monthly-actuals-score CONFIG.yaml
       au-fpa-pack schedules CONFIG.yaml
       au-fpa-pack payroll-forecast CONFIG.yaml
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
       au-fpa-pack model-export CONFIG.yaml OUTPUT.xlsx
       au-fpa-pack divest CONFIG.json
       au-fpa-pack net-debt-to-ebitda CONFIG.json
       au-fpa-pack price-volume-mix CONFIG.yaml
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
       au-fpa-pack payments-by-month CONFIG.yaml
       au-fpa-pack tax-cashflow-overlay CONFIG.yaml
       au-fpa-pack tax-report CONFIG.yaml
       au-fpa-pack three-way CONFIG.yaml
       au-fpa-pack cashflow CONFIG.yaml [--delay FROM_MONTH TO_MONTH AMOUNT]";

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn forecast(
    config: &Path,
    args: &[std::ffi::OsString],
) -> Result<String, Box<dyn std::error::Error>> {
    let alternatives = match args {
        [] => None,
        [flag, file] if flag == "--scenarios" => Some(read(file.as_ref())?),
        _ => return Err(USAGE.into()),
    };
    let result = au_fpa_pack::cash13(&read(config)?, alternatives.as_deref())?;
    Ok(serde_json::to_string(&result)?)
}

fn calculate<T: serde::Serialize>(
    config: &Path,
    model: fn(&str) -> Result<T, String>,
) -> Result<String, Box<dyn std::error::Error>> {
    let result = model(&read(config)?)?;
    Ok(serde_json::to_string(&result)?)
}

fn hardcode_report(args: &[OsString]) -> Result<String, Box<dyn std::error::Error>> {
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
            writeln!(
                io::stdout().lock(),
                "{}",
                serde_json::to_string_pretty(&reply)?
            )?;
            Ok(ExitCode::FAILURE)
        }
    }
}

fn run() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let output = match args.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => USAGE.into(),
        [flag] if flag == "--version" => concat!("au-fpa-pack ", env!("CARGO_PKG_VERSION")).into(),
        [command, config, rest @ ..] if command == "cash13" => forecast(config.as_ref(), rest)?,
        [command, rest @ ..] if command == "cash13-from-export" => {
            return cash13_export_cli::run(rest);
        }
        [command, rest @ ..] if command == "manifest-write" || command == "manifest-verify" => {
            return output_manifest_cli::run(command == "manifest-write", rest);
        }
        [command, rest @ ..] if command == "xero-report" => xero_files_cli::report(rest)?,
        [command, file, rest @ ..] if command == "fy-summary" => {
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
            serde_json::to_string(&summarise(&read(file.as_ref())?, by)?)?
        }
        [command, flag, model, actual, rest @ ..]
            if command == "variance-summary" && flag == "--csv" =>
        {
            let tolerance = match rest {
                [] => 0.01,
                [option, value] if option == "--tolerance" => {
                    python_text::parse_float(value.to_str().ok_or(USAGE)?)
                        .ok_or("tolerance must be a number")?
                }
                _ => return Err(USAGE.into()),
            };
            serde_json::to_string(&au_fpa_pack::variance_summary(
                &au_fpa_pack::read_pl_csv(model.as_ref())?,
                &au_fpa_pack::read_pl_csv(actual.as_ref())?,
                tolerance,
            )?)?
        }
        [command, rest @ ..] if command == "hardcode-report" => hardcode_report(rest)?,
        [command, file] if command == "verify-structure" => {
            serde_json::to_string(&au_fpa_pack::verify_structure(Path::new(file))?)?
        }
        [command, rest @ ..] if command == "xero-budget" => xero_files_cli::budget(rest)?,
        [command, rest @ ..] if command == "xero-reimport" => xero_files_cli::reimport(rest)?,
        [command, rest @ ..] if command == "mcp-serve" => return mcp_serve(rest),
        [command, rest @ ..] if command == "inspect-data" || command == "source-profile" => {
            return workspace_cli::run(command == "inspect-data", rest);
        }
        [command, rest @ ..] if command.to_str().is_some_and(registry_cli::supports) => {
            return registry_cli::run(command.to_str().expect("supported command is UTF-8"), rest);
        }
        [command, rest @ ..] if command.to_str().is_some_and(research_cli::supports) => {
            research_cli::run(command.to_str().expect("supported command is UTF-8"), rest)?
        }
        [command, rest @ ..] if command.to_str().is_some_and(portfolio_cli::supports) => {
            portfolio_cli::run(command.to_str().expect("supported command is UTF-8"), rest)?
        }
        [command, config, output, rest @ ..] if command == "cash13-workbook" => {
            let scenarios = match rest {
                [] => None,
                [flag, file] if flag == "--scenarios" => Some(Path::new(file)),
                _ => return Err(USAGE.into()),
            };
            let report =
                au_fpa_pack::cash13_workbook(Path::new(config), Path::new(output), scenarios)?;
            serde_json::to_string(&report)?
        }
        [command, config, rest @ ..] if command == "model-assumptions" => {
            let previous = match rest {
                [] => None,
                [flag, file] if flag == "--previous" => Some(read(file.as_ref())?),
                _ => return Err(USAGE.into()),
            };
            let report =
                au_fpa_pack::model_assumptions(&read(config.as_ref())?, previous.as_deref())?;
            serde_json::to_string(&report)?
        }
        [command, config, output] if command == "model-export" => {
            let report = au_fpa_pack::model_export(Path::new(config), Path::new(output))?;
            serde_json::to_string(&report)?
        }
        [command, config, flag, from, to, value] if command == "cashflow" && flag == "--delay" => {
            let rows = au_fpa_pack::cashflow_from_config(&read(config.as_ref())?)?;
            let shifted = au_fpa_pack::apply_receipt_delay(
                &rows,
                from.to_str().ok_or(USAGE)?,
                to.to_str().ok_or(USAGE)?,
                value.to_str().ok_or(USAGE)?.parse()?,
            )?;
            serde_json::to_string(&shifted)?
        }
        [command, evidence, config] if command == "depreciation-schedule" => {
            let evidence = au_fpa_pack::load_depreciation_evidence(Path::new(evidence))?;
            let result = au_fpa_pack::depreciation_schedule(&evidence, &read(Path::new(config))?)?;
            serde_json::to_string(&result)?
        }
        [command, config] => {
            let file = Path::new(config);
            match command.to_str() {
                Some("cashflow") => calculate(file, au_fpa_pack::cashflow_from_config)?,
                Some("schedules") => calculate(file, au_fpa_pack::schedules_from_config)?,
                Some("bas-schedule") => calculate(file, au_fpa_pack::bas_schedule)?,
                Some("monthly-gst") => calculate(file, au_fpa_pack::monthly_gst)?,
                Some("gst-weekly-flows") => calculate(file, au_fpa_pack::gst_weekly_flows)?,
                Some("payday-super-deadline") => {
                    calculate(file, au_fpa_pack::payday_super_deadline)?
                }
                Some("payg-instalment-schedule") => {
                    calculate(file, au_fpa_pack::payg_instalment_schedule)?
                }
                Some("fbt-schedule") => calculate(file, au_fpa_pack::fbt_schedule)?,
                Some("fbt-weekly-flows") => calculate(file, au_fpa_pack::fbt_weekly_flows)?,
                Some("company-tax-schedule") => calculate(file, au_fpa_pack::company_tax_schedule)?,
                Some("individual-trust-tax-schedule") => {
                    calculate(file, au_fpa_pack::individual_trust_tax_schedule)?
                }
                Some("income-tax-payment") => calculate(file, au_fpa_pack::income_tax_payment)?,
                Some("payment-plan-estimate") => {
                    calculate(file, au_fpa_pack::payment_plan_estimate)?
                }
                Some("payment-plan-weekly-flows") => {
                    calculate(file, au_fpa_pack::payment_plan_weekly_flows)?
                }
                Some("forecast-review") => calculate(file, au_fpa_pack::review_forecast)?,
                Some("figure-ties") => {
                    let problems = au_fpa_pack::figure_ties(&read(file)?)?;
                    writeln!(io::stdout().lock(), "{}", serde_json::to_string(&problems)?)?;
                    return Ok(ExitCode::from(u8::from(!problems.is_empty())));
                }
                Some("divest") => {
                    let input = read(file)?;
                    serde_json::to_string(&au_fpa_pack::divest(&input)?)?
                }
                Some("net-debt-to-ebitda") => calculate(file, au_fpa_pack::net_debt_to_ebitda)?,
                Some("price-volume-mix") => calculate(file, au_fpa_pack::price_volume_mix)?,
                Some("pl-csv") => serde_json::to_string(&au_fpa_pack::read_pl_csv(file)?)?,
                Some("reconcile") => calculate(file, au_fpa_pack::reconcile_from_config)?,
                Some("variance-summary") => {
                    calculate(file, au_fpa_pack::variance_summary_from_config)?
                }
                Some("segment-pnl") => calculate(file, au_fpa_pack::segment_pnl_from_config)?,
                Some("segment-rollup") => calculate(file, au_fpa_pack::segment_rollup_from_config)?,
                Some("segment-channels") => {
                    calculate(file, au_fpa_pack::segment_channels_from_config)?
                }
                Some("sku-profitability") => {
                    calculate(file, au_fpa_pack::sku_profitability_from_config)?
                }
                Some("asset-movement") => calculate(file, au_fpa_pack::asset_movement)?,
                Some("depreciation-evidence") => {
                    serde_json::to_string(&au_fpa_pack::load_depreciation_evidence(file)?)?
                }
                Some("payments-by-month") => calculate(file, au_fpa_pack::payments_by_month)?,
                Some("tax-cashflow-overlay") => {
                    calculate(file, au_fpa_pack::build_tax_cashflow_overlay)?
                }
                Some("tax-report") => calculate(file, au_fpa_pack::tax_report)?,
                Some("three-way") => calculate(file, au_fpa_pack::three_way_from_config)?,
                Some("payroll-forecast") => {
                    calculate(file, au_fpa_pack::payroll_forecast_from_config)?
                }
                Some("settlement-events") => {
                    calculate(file, au_fpa_pack::settlement_events_from_config)?
                }
                Some("monthly-settlement") => calculate(file, au_fpa_pack::monthly_settlement)?,
                Some("weekly-settlement") => calculate(file, au_fpa_pack::settlement_weekly_flows)?,
                Some("collections") => calculate(file, au_fpa_pack::collections)?,
                Some("collection-profile") => {
                    calculate(file, au_fpa_pack::collection_profile_from_history)?
                }
                Some("risk-week-actions") => calculate(file, au_fpa_pack::risk_week_actions)?,
                Some("predicted-receipts") => calculate(file, au_fpa_pack::predicted_receipts)?,
                Some("weekly-actuals-score") => calculate(file, au_fpa_pack::weekly_actuals_score)?,
                Some("monthly-actuals-score") => {
                    calculate(file, au_fpa_pack::monthly_actuals_score)?
                }
                Some("reforecast") => calculate(file, au_fpa_pack::reforecast_from_actuals)?,
                Some("cash-floor-bands") => calculate(file, au_fpa_pack::cash_floor_bands)?,
                _ => return Err(USAGE.into()),
            }
        }
        _ => return Err(USAGE.into()),
    };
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
