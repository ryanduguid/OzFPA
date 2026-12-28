//! OzFPA weekly and monthly cash forecasts, payment estimates, actions and scoring.
#![forbid(unsafe_code)]

mod actions;
mod actuals;
mod assumptions;
mod bands;
mod borrowing_base;
#[cfg(test)]
mod borrowing_base_tests;
mod calendar;
mod capital;
mod cash13_exports;
mod cash13_workbook;
mod cash_inputs;
mod collections;
#[cfg(test)]
mod coverage_core_tests;
#[cfg(test)]
mod coverage_mcp_tests;
#[cfg(test)]
mod coverage_portfolio_tests;
#[cfg(test)]
mod coverage_registry_tests;
#[cfg(test)]
mod coverage_tests;
#[cfg(all(test, unix))]
mod coverage_unix_edges_tests;
#[cfg(test)]
mod coverage_workspace_tests;
#[cfg(test)]
mod coverage_xero_tests;
mod dated;
mod depreciation;
mod depreciation_amount;
mod depreciation_json;
mod discounts;
#[cfg(test)]
mod discounts_tests;
mod divestiture;
mod divestiture_amount;
mod driver_snapshot;
mod drivers;
mod entity;
mod fbt;
mod figures;
mod forecast_review;
mod forecast_score;
mod grant_cash;
mod grant_liquidity;
mod gst;
mod hardcodes;
mod income_tax;
mod inflation;
mod inputs;
mod invoice_cash;
mod lineage_registry;
mod mcp;
mod mcp_tools;
mod mcp_workspace;
mod model;
mod model_registry;
mod monthly;
mod output_manifest;
mod payday_super;
mod payg_instalments;
mod payment_plan;
mod payroll_due;
mod payroll_events;
mod payroll_forecast;
mod portfolio;
mod project_cash;
mod pvm;
mod python_text;
mod quarter_archive;
mod quarter_close;
mod random;
mod receivables;
mod reconcile;
mod reforecast;
mod reporting;
mod research;
mod restricted_cash;
mod role_payments;
mod role_withholding;
#[cfg(test)]
mod schedule_precision_tests;
mod schedules;
mod score;
mod segments;
mod settlement;
mod sku;
mod snapshot;
mod source_reconciliation;
mod statements;
mod structure;
mod table_profile;
mod tax_cashflow;
mod tax_dates;
mod tax_report;
mod weekly;
mod weekly_decisions;
#[cfg(test)]
mod weekly_tests;
mod workbook;
mod workbook_output;
#[cfg(test)]
mod workbook_tests;
mod workspace_admin;
mod workspace_connector_templates;
mod workspace_connectors;
mod workspace_context;
mod workspace_doctor;
mod workspace_entrypoints;
mod workspace_index;
mod workspace_inspection;
mod workspace_intake;
mod workspace_learning;
mod workspace_onboarding;
mod workspace_research;
mod workspace_status;
mod workspace_storage;
#[cfg(windows)]
mod workspace_windows;
mod workspace_yaml;
mod workspace_yaml_text;
mod xero_budget;
mod xero_csv;
mod xero_reimport;
mod xero_report;

pub use actions::{Action, risk_week_actions};
pub use assumptions::{Assumption, AssumptionReport, model_assumptions};
pub use bands::{BandSummary, CashFloorBands, DelayRange, Percentiles, WeekLow, cash_floor_bands};
pub use borrowing_base::{
    BorrowingBaseConfig, BorrowingBaseForecastWeek, BorrowingBaseWeek, ReceivableItem,
    borrowing_base_forecast, borrowing_base_schedule,
};
pub use calendar::{
    FiscalSummary, complete_fy_summary_from_config, format_au_date, fy_half_label, fy_label,
    fy_month_range, fy_quarter_label, fy_summary, fy_summary_from_config, fy_year,
};
pub use cash13_exports::{
    BreachRisk, Cash13Export, Cash13ExportBas, Cash13ExportFiles, Cash13ExportOptions,
    Cash13ExportReceipt, Cash13ExportTax, Cash13ExportTotal, Cash13FileReceipt, Cash13TaxExport,
    Cash13TaxOptions, Cash13TaxPeriod, Cash13TaxReceipt, LoanSummary, PayrollSummary,
    ReceivablesPrediction, UnresolvedDueDate, cash13_config_from_export_files,
    cash13_config_from_exports, cash13_config_from_exports_with_tax,
};
pub use cash13_workbook::{
    Cash13Runway, Cash13Workbook, cash13_to_excel, cash13_workbook, forecast_to_excel,
};
pub use collections::{Collection, Collections, Debtor, collections};
pub use depreciation::{
    DepreciationEvidence, DepreciationMonth, MovementCheck, asset_movement, depreciation_schedule,
    load_depreciation_evidence,
};
pub use discounts::{
    DiscountEvaluation, PayableBill, evaluate_early_pay_discounts, implied_annual_rate,
};
pub use divestiture::{DivestedForecast, ForecastCell, divest, net_debt_to_ebitda};
pub use drivers::{
    ABS_BASE, ABS_DATAFLOWS, ABS_FREQUENCIES, DriverSeries, RBA_BASE, RBA_SERIES, SkipReason,
    SkippedObservation, abs_series, rba_series,
};
pub use entity::Channel;
pub use fbt::{fbt_schedule, fbt_weekly_flows};
pub use figures::{FigureTie, figure_problems, figure_ties};
pub use forecast_review::{ForecastFinding, ForecastReview, ForecastReviewStatus, review_forecast};
pub use forecast_score::{score_forecast, score_forecast_from_config};
pub use grant_cash::grant_cash;
pub use gst::{BasPayment, GstFlows, GstMonth, bas_schedule, gst_weekly_flows, monthly_gst};
pub use gst::{Channel as LodgmentChannel, Cycle as BasCycle};
pub use hardcodes::{Hardcode, HardcodeReport, KERNEL_LITERALS, formula_literals, hardcode_report};
pub use income_tax::{company_tax_schedule, income_tax_payment, individual_trust_tax_schedule};
pub use inflation::{
    InflationPriceSplit, decompose_price_inflation, deflate_series, index_change, nominal_rate,
    real_rate, rebase_index,
};
pub use inputs::{Config, Flow, Recurrence};
pub use invoice_cash::{invoice_cash, supplier_cash};
pub use lineage_registry::{MappingRule, SourceRecord};
pub use mcp::McpServer;
pub use model::{apply_receipt_delay, cashflow_from_config};
pub use model_registry::{
    ModelApproval, ModelRegistry, ModelVersion, PromotionRecord, load_model_registry,
};
pub use monthly::{
    MonthlyTable, aggregate_periods, extract_lines, holdout_backtest, monthly_actuals_score,
};
pub use output_manifest::{OutputManifest, verify_output_manifest, write_output_manifest};
pub use payday_super::{PaydaySuperDeadline, PaydaySuperKind, payday_super_deadline};
pub use payg_instalments::{PaygInstalment, payg_instalment_schedule};
pub use payment_plan::{
    PaymentPlanEstimate, PlanPayment, payment_plan_estimate, payment_plan_weekly_flows,
};
pub use payroll_due::{
    PaygDueRule, PaygWithholder, PayrollBusinessCalendar, PayrollDueRules, PayrollHolidayCalendar,
    payroll_tax_due_date, super_guarantee_due_date,
};
pub use payroll_events::{
    PayrollMonth, Withholding, settlement_events, settlement_events_from_config,
};
pub use payroll_forecast::{
    PayrollAssumptions, PayrollForecast, PayrollForecastRow, PayrollRateTable, PayrollRole,
    PayrollTaxRate, RateAbove, SuperGuaranteeRate, payroll_forecast, payroll_forecast_from_config,
};
pub use portfolio::{
    APPROVAL_STATEMENT, ApprovalScope, AttestedPriorValidation, BestSnapshot,
    ConfidentialityReview, MINEABLE_DRIVERS, Portfolio, PortfolioLibrary, PriorCandidate,
    PriorValidation, PromotedPrior, PromotionApproval, SeededConfig, SkillCandidate,
    WORKSPACE_ID_LENGTH, WorkspaceSeed, approval_path, attest_validation, best_portfolio_snapshot,
    business_name, check_prior_approval, check_skill_approval, load_library, load_portfolio,
    load_promotion_approval, normalised_business_name, prior_candidate_digest, prior_digest_for,
    promote_prior, promote_skill, record_promotion_approval, record_screen_findings,
    recover_snapshot_actuals, resolved_support, screen_prior_candidate, screen_skill_candidate,
    seed_from_library, skill_candidate_digest, skill_tree, validation_is_attested, withdraw_prior,
    workspace_id,
};
pub use project_cash::project_cash;
pub use pvm::{PriceVolumeMix, PriceVolumeMixLine, price_volume_mix, revenue_bridge};
pub use quarter_archive::quarter_archive;
pub use quarter_close::quarter_close;
pub use receivables::{
    Id, Invoice, PaidHistory, Prediction, Predictions, collection_profile_from_history,
    predicted_receipts,
};
pub use reconcile::{
    VarianceLine, VarianceSummary, reconcile, reconcile_from_config, variance_summary,
    variance_summary_from_config,
};
pub use reforecast::{InvoiceChange, Reforecast, reforecast_from_actuals};
pub use reporting::{BriefingRunway, format_cash, to_briefing_md};
pub use research::{
    EpochEvaluation, EpochEvidence, EpochStatus, MetricDirection, MetricObjective, ResearchEpoch,
    ResearchObjective, evaluate_challenger,
};
pub use restricted_cash::restricted_cash;
pub use role_payments::RolePayment;
pub use role_withholding::{WithholdingReport, calculate_role_withholding};
pub use schedules::{
    EntityConfig, Schedules, cogs_from_config, debt_from_config, load_config, opex_from_config,
    revenue_from_config, schedules_from_config, working_capital_from_config,
};
pub use score::{Score, WeeklyScore, magnitude_cap, persistent_miss, weekly_actuals_score};
pub use segments::{
    Segment, SegmentLine, SegmentProfit, roll_up_segments, segment_channels_from_config,
    segment_pnl, segment_pnl_from_config, segment_rollup_from_config, segments_to_channels,
};
pub use settlement::{PayrollEvent, monthly_settlement, settlement_weekly_flows};
pub use sku::{
    Sku, SkuLine, SkuProfitability, pareto_breakpoint, sku_profitability,
    sku_profitability_from_config,
};
pub use source_reconciliation::{
    AccountColumns, AccountReconciliation, ControlVariance, FlatActuals, MappingCoverage,
    ReconciliationControls, flat_actuals_table, read_pl_csv, reconcile_account_table,
};
pub use statements::{ThreeWayForecast, three_way_from_config};
pub use structure::{StructureReport, verify_structure};
pub use table_profile::{TableProfile, profile_table};
pub use tax_cashflow::{
    TaxCash, TaxCashflowOverlay, TaxObligation, TaxPeriod, build_tax_cashflow_overlay,
};
pub use tax_dates::{TaxFlows, TaxPayment};
pub use tax_report::{TaxRow, payments_by_month, tax_report};
pub use weekly::{apply_scenario, expand_flow, load_cash13_config};
pub use weekly_decisions::{cash13_decisions, opening_buffer};
pub use workbook_output::{ModelExport, model_export, model_to_excel};
pub use workspace_admin::{CompanyWorkspace, InitResult};
pub use workspace_connectors::{
    ConnectorManifest, ConnectorScaffold, ConnectorValidation, ScaffoldedConnector,
};
pub use workspace_context::{
    MemoryContext, MemoryHit, build_context_pack, render_context_pack, search_memory,
};
pub use workspace_doctor::{WorkspaceCheck, WorkspaceReport, diagnose_workspace};
pub use workspace_entrypoints::CompanyEntrypoint;
pub use workspace_index::{
    MemoryEntry, MemoryIndex, build_memory_index, load_memory_index, save_memory_index,
};
pub use workspace_inspection::{DataFile, DataInspection, inspect_data_files};
pub use workspace_intake::{
    DEFAULT_INTAKE_QUESTION_LIMIT, Intake, IntakeFact, IntakeQuestion, IntakeRecord,
};
pub use workspace_learning::{
    CheckResult, Correction, CorrectionOverride, Experiment, ExperimentCheck, Scorecard,
    render_scorecard, saved_record,
};
pub use workspace_onboarding::{ArchitectureProposal, OnboardingOutputs};
pub use workspace_research::{load_epoch, load_epochs, load_research_objective};
pub use workspace_status::WorkspaceStatus;
pub use xero_budget::{XeroBudget, read_xero_budget, read_xero_budget_controls};
pub use xero_reimport::{
    XeroReimportComparison, XeroSourceValue, compare_xero_reimport, xero_reimport_from_file,
};
pub use xero_report::{XeroAccountIdentity, XeroReport, XeroRow, read_xero_report};

use caseless::default_case_fold_str;
use inputs::{Alternatives, Scenario, magnitude, name, parse};
use serde::Serialize;
use weekly::totals;

/// The base weekly path and one summary for each case, base first.
#[derive(Debug, Serialize)]
pub struct Forecast {
    pub weekly: Vec<Week>,
    pub scenarios: Vec<Summary>,
    /// The configuration's notes for the reader.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// A week numbered from 1. Without debt or liquidity policy inputs, facility capacity never changes the cash balance.
#[derive(Debug, Serialize)]
pub struct Week {
    pub week: usize,
    pub receipts: f64,
    pub disbursements: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub facility_draws: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub facility_repayments: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub facility_interest: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_draws: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_repayments: Option<f64>,
    pub net_cash: f64,
    pub ending_cash: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drawn_balance: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_facility: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headroom: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_liquidity_breach: Option<bool>,
}

/// The earliest trough wins a tie. A zero balance is not a negative week.
#[derive(Debug, Serialize)]
pub struct Summary {
    pub scenario: String,
    pub min_cash: f64,
    pub min_week: usize,
    pub first_negative_week: Option<usize>,
    pub negative_weeks: Vec<usize>,
    #[serde(flatten)]
    pub facility: Option<Facility>,
    #[serde(flatten)]
    pub liquidity_covenant: Option<LiquidityCovenant>,
    pub ending_cash: f64,
}

/// Weeks strictly below the specified headroom buffer.
#[derive(Clone, Debug, Serialize)]
pub struct Facility {
    pub min_headroom: f64,
    pub first_headroom_breach_week: Option<usize>,
    pub headroom_breach_weeks: Vec<usize>,
}

/// Weeks strictly below the specified minimum liquidity covenant.
#[derive(Clone, Debug, Serialize)]
pub struct LiquidityCovenant {
    pub first_min_liquidity_breach_week: Option<usize>,
    pub min_liquidity_breach_weeks: Vec<usize>,
}

/// Read the same typed YAML files as the OzFPA weekly cash model.
///
/// Returns an error for invalid inputs or non-finite projections.
/// No result is returned unless every scenario succeeds.
///
/// ```
/// let result = au_fpa_pack::cash13("opening_cash: 500", None)?;
/// assert_eq!(result.weekly.len(), 13);
/// assert_eq!(result.scenarios[0].ending_cash, 500.0);
/// # Ok::<(), String>(())
/// ```
pub fn cash13(config: &str, scenarios: Option<&str>) -> Result<Forecast, String> {
    cash13_with_config(config, scenarios).map(|(report, _)| report)
}

pub(crate) fn cash13_with_config(
    config: &str,
    scenarios: Option<&str>,
) -> Result<(Forecast, Config), String> {
    let cfg: Config = parse(config).map_err(|e| format!("forecast: {e}"))?;
    let report = cash13_from_config(&cfg, scenarios)?;
    Ok((report, cfg))
}

/// Forecast already loaded weekly inputs, optionally comparing a YAML list of scenarios.
pub fn cash13_from_config(cfg: &Config, scenarios: Option<&str>) -> Result<Forecast, String> {
    forecast_cases(cfg, scenarios).map(|(report, _)| report)
}

fn forecast_cases(
    cfg: &Config,
    scenarios: Option<&str>,
) -> Result<(Forecast, Vec<Scenario>), String> {
    cfg.validate()?;
    let alternatives = match scenarios {
        Some(text) => {
            parse::<Alternatives>(text)
                .map_err(|e| format!("scenarios: {e}"))?
                .scenarios
        }
        None => Vec::new(),
    };
    const MAX_SCENARIOS: usize = 8;
    if alternatives.len() > MAX_SCENARIOS {
        return Err(format!(
            "at most {MAX_SCENARIOS} scenarios besides the base"
        ));
    }
    let mut names = vec![String::from("base")];
    let weekly = cfg.project(&Scenario::default())?;
    let mut summaries = vec![cfg.summary("base", &weekly)];
    for case in &alternatives {
        let label = name(&case.name)?;
        let folded = default_case_fold_str(label);
        if names.contains(&folded) {
            return Err("scenario names must be unique and must not be 'base'".into());
        }
        names.push(folded);
        let path = cfg.project(case).map_err(|e| format!("{label}: {e}"))?;
        summaries.push(cfg.summary(label, &path));
    }
    Ok((
        Forecast {
            weekly,
            scenarios: summaries,
            notes: cfg.notes.clone(),
        },
        alternatives,
    ))
}

pub(crate) fn cent_round(x: f64) -> f64 {
    let scaled = x * 100.0;
    if scaled.is_finite() {
        scaled.round_ties_even() / 100.0
    } else {
        x
    }
}

pub(crate) fn next_drawn(drawn: f64, week: usize) -> Result<f64, String> {
    if drawn.is_finite() && drawn < 0.0 {
        if (drawn * 100.0).round_ties_even() < 0.0 {
            return Err(format!(
                "facility repayments exceed drawn balance in week {week}"
            ));
        }
        return Ok(0.0);
    }
    Ok(drawn)
}

fn next_drawn_capped(drawn: f64, limit: f64, week: usize) -> Result<f64, String> {
    let drawn = next_drawn(drawn, week)?;
    if drawn.is_finite() && drawn > limit {
        if ((drawn - limit) * 100.0).round_ties_even() > 0.0 {
            return Err(format!(
                "facility draws exceed facility_limit in week {week}"
            ));
        }
        return Ok(limit);
    }
    Ok(drawn)
}

impl Config {
    pub(crate) fn has_debt(&self) -> bool {
        self.opening_drawn > 0.0
            || !self.facility_draws.is_empty()
            || !self.facility_repayments.is_empty()
    }

    pub(crate) fn has_liquidity_policy(&self) -> bool {
        self.auto_draw || self.sweep_surplus
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        weekly::window(self.weeks, self.window_start)?;
        magnitude(self.headroom_buffer, "headroom_buffer")?;
        magnitude(self.opening_drawn, "opening_drawn")?;
        if let Some(rate) = self.facility_rate {
            if !rate.is_finite() {
                return Err("facility_rate must be finite".into());
            }
            if !(0.0..=1.0).contains(&rate) {
                return Err("facility_rate must be between 0 and 1".into());
            }
        }
        if let Some(floor) = self.min_cash {
            magnitude(floor, "min_cash")?;
        }
        if let Some(floor) = self.min_liquidity {
            magnitude(floor, "min_liquidity")?;
        }
        if let Some(limit) = self.facility_limit {
            magnitude(limit, "facility_limit")?;
            if self.opening_drawn > limit {
                return Err("opening_drawn exceeds facility_limit".into());
            }
        } else if self.headroom_buffer > 0.0 {
            return Err("headroom_buffer needs a facility_limit".into());
        } else if self.has_debt() {
            return Err(
                "opening_drawn, facility_draws and facility_repayments need a facility_limit"
                    .into(),
            );
        } else if self.facility_rate.is_some() {
            return Err("facility_rate needs a facility_limit".into());
        } else if self.has_liquidity_policy() {
            return Err("auto_draw and sweep_surplus need a facility_limit".into());
        }
        if self.auto_draw && self.min_cash.is_none() {
            return Err("auto_draw needs min_cash".into());
        }
        Ok(())
    }

    pub(crate) fn apply_policy(
        &self,
        mut balance: f64,
        mut drawn: f64,
        limit: f64,
    ) -> (f64, f64, f64, f64) {
        let (mut auto_draw, mut auto_repay) = (0.0, 0.0);
        if !balance.is_finite() || !drawn.is_finite() {
            return (balance, drawn, auto_draw, auto_repay);
        }
        if self.auto_draw
            && let Some(floor) = self.min_cash
        {
            let deficit = floor - balance;
            let available = (limit - drawn).max(0.0);
            if deficit > 0.0
                && (deficit * 100.0).round_ties_even() > 0.0
                && (available * 100.0).round_ties_even() > 0.0
            {
                auto_draw = deficit.min(available);
                balance += auto_draw;
                drawn += auto_draw;
            }
        }
        if self.sweep_surplus {
            let keep = self.min_cash.unwrap_or(0.0) + self.headroom_buffer;
            let surplus = balance - keep;
            if surplus > 0.0
                && (surplus * 100.0).round_ties_even() > 0.0
                && (drawn * 100.0).round_ties_even() > 0.0
            {
                auto_repay = surplus.min(drawn);
                balance -= auto_repay;
                drawn = (drawn - auto_repay).max(0.0);
            }
        }
        (balance, drawn, auto_draw, auto_repay)
    }

    pub(crate) fn project(&self, case: &Scenario) -> Result<Vec<Week>, String> {
        let receipts = totals(
            self,
            &self.receipts,
            &case.receipts,
            &case.add_receipts,
            &case.extra_receipts,
        )?;
        let payments = totals(
            self,
            &self.disbursements,
            &case.disbursements,
            &case.add_disbursements,
            &case.extra_payments,
        )?;
        self.path(
            case.opening_cash.unwrap_or(self.opening_cash),
            receipts,
            payments,
        )
    }

    fn debt_path(
        &self,
        limit: f64,
        mut balance: f64,
        receipts: Vec<f64>,
        payments: Vec<f64>,
    ) -> Result<Vec<Week>, String> {
        let none = std::collections::BTreeMap::new();
        let draws = totals(self, &self.facility_draws, &[], &[], &none)?;
        let repayments = totals(self, &self.facility_repayments, &[], &[], &none)?;
        let show_auto = self.has_liquidity_policy();
        let covenant_floor = self.min_liquidity.map(cent_round);
        let mut drawn = self.opening_drawn;
        let mut path = Vec::with_capacity(self.weeks);
        for i in 0..self.weeks {
            let (r, d, draw, repay) = (receipts[i], payments[i], draws[i], repayments[i]);
            let interest = self.facility_rate.map_or(0.0, |rate| {
                let raw = drawn * rate / 52.0;
                if raw == 0.0 { 0.0 } else { raw }
            });
            let delta = draw - repay;
            balance += (r - d - interest) + delta;
            if !balance.is_finite() {
                return Err(format!("non-finite projection in week {}", i + 1));
            }
            drawn = next_drawn_capped(drawn + delta, limit, i + 1)?;
            let (next_balance, next_drawn_val, auto_d, auto_r) =
                self.apply_policy(balance, drawn, limit);
            balance = next_balance;
            drawn = next_drawn_val;
            let (week_draw, week_repay) = (draw + auto_d, repay + auto_r);
            let net_cash = (r - d - interest) + (week_draw - week_repay);
            let available = limit - drawn;
            let headroom = balance + available;
            let vals = [
                r, d, interest, week_draw, week_repay, auto_d, auto_r, net_cash, balance, drawn,
                available, headroom,
            ];
            if !vals.into_iter().all(f64::is_finite) {
                return Err(format!("non-finite projection in week {}", i + 1));
            }
            path.push(Week {
                week: i + 1,
                receipts: r,
                disbursements: d,
                facility_draws: Some(week_draw),
                facility_repayments: Some(week_repay),
                facility_interest: self.facility_rate.map(|_| interest),
                auto_draws: show_auto.then_some(auto_d),
                auto_repayments: show_auto.then_some(auto_r),
                net_cash,
                ending_cash: balance,
                drawn_balance: Some(drawn),
                available_facility: Some(available),
                headroom: Some(headroom),
                min_liquidity_breach: covenant_floor.map(|floor| cent_round(headroom) < floor),
            });
        }
        Ok(path)
    }

    fn path(
        &self,
        mut balance: f64,
        receipts: Vec<f64>,
        payments: Vec<f64>,
    ) -> Result<Vec<Week>, String> {
        if let Some(limit) = self.facility_limit.filter(|_| {
            self.has_debt() || self.has_liquidity_policy() || self.facility_rate.is_some()
        }) {
            return self.debt_path(limit, balance, receipts, payments);
        }
        let covenant_floor = self.min_liquidity.map(cent_round);
        let mut path = Vec::with_capacity(self.weeks);
        for (i, (receipts, disbursements)) in receipts.into_iter().zip(payments).enumerate() {
            // Keep the Python order of operations, including the separate net.
            let net_cash = receipts - disbursements;
            balance += net_cash;
            let headroom = self.facility_limit.map(|limit| balance + limit);
            if !balance.is_finite() || headroom.is_some_and(|h| !h.is_finite()) {
                return Err(format!("non-finite projection in week {}", i + 1));
            }
            let liquidity = headroom.unwrap_or(balance);
            path.push(Week {
                week: i + 1,
                receipts,
                disbursements,
                facility_draws: None,
                facility_repayments: None,
                facility_interest: None,
                auto_draws: None,
                auto_repayments: None,
                net_cash,
                ending_cash: balance,
                drawn_balance: None,
                available_facility: None,
                headroom,
                min_liquidity_breach: covenant_floor.map(|floor| cent_round(liquidity) < floor),
            });
        }
        Ok(path)
    }

    fn summary(&self, scenario: &str, path: &[Week]) -> Summary {
        let mut low = &path[0];
        let mut min_headroom: Option<f64> = None;
        let mut negative_weeks = Vec::new();
        let mut breaches = Vec::new();
        let mut covenant_breaches = Vec::new();
        // Like pandas `round(2)`, compare to the cent with ties to even; keep the raw lowest week.
        let buffer = cent_round(self.headroom_buffer);
        let covenant_floor = self.min_liquidity.map(cent_round);
        for row in path {
            if row.ending_cash < low.ending_cash {
                low = row;
            }
            if let Some(headroom) = row.headroom {
                min_headroom = Some(min_headroom.map_or(headroom, |cur| cur.min(headroom)));
                if cent_round(headroom) < buffer {
                    breaches.push(row.week);
                }
            }
            if let Some(floor) = covenant_floor
                && cent_round(row.headroom.unwrap_or(row.ending_cash)) < floor
            {
                covenant_breaches.push(row.week);
            }
            if cent_round(row.ending_cash) < 0.0 {
                negative_weeks.push(row.week);
            }
        }
        Summary {
            scenario: scenario.into(),
            min_cash: low.ending_cash,
            min_week: low.week,
            first_negative_week: negative_weeks.first().copied(),
            negative_weeks,
            facility: min_headroom.map(|min_headroom| Facility {
                min_headroom,
                first_headroom_breach_week: breaches.first().copied(),
                headroom_breach_weeks: breaches,
            }),
            liquidity_covenant: self.min_liquidity.map(|_| LiquidityCovenant {
                first_min_liquidity_breach_week: covenant_breaches.first().copied(),
                min_liquidity_breach_weeks: covenant_breaches,
            }),
            ending_cash: path[self.weeks - 1].ending_cash,
        }
    }
}
