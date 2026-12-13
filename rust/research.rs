//! Research objectives, evidence scoring and saved epoch validation.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize, de};
use yaml_serde::Value;

use crate::{
    inputs::space,
    lineage_registry::{saved_version, version_one},
    python_text::quote,
    score,
    workspace_learning::{CheckResult, ExperimentCheck, Finite, finite_float, numeric_scalar},
    xero_csv::quoted_list,
};

/// Whether a metric improves as its value decreases or increases.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MetricDirection {
    #[default]
    Lower,
    Higher,
}

/// A named metric and its relative weight in the objective.
#[derive(Debug, Deserialize, Serialize)]
pub struct MetricObjective {
    pub name: String,
    #[serde(deserialize_with = "finite_float")]
    pub weight: f64,
    #[serde(default)]
    pub direction: MetricDirection,
}

/// The metrics, hard checks and thresholds used to judge a challenger.
#[derive(Debug, Deserialize, Serialize)]
pub struct ResearchObjective {
    pub metrics: Vec<MetricObjective>,
    #[serde(default)]
    pub hard_checks: Vec<String>,
    #[serde(default, deserialize_with = "finite_float")]
    pub min_improvement: f64,
    #[serde(default, deserialize_with = "finite_float")]
    pub complexity_penalty: f64,
    #[serde(default, deserialize_with = "optional_number")]
    pub max_metric_regression: Option<f64>,
}

impl ResearchObjective {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.metrics.is_empty() {
            return Err("research objective must include at least one metric".into());
        }
        if !self.min_improvement.is_finite()
            || !self.complexity_penalty.is_finite()
            || self.metrics.iter().any(|metric| !metric.weight.is_finite())
            || self
                .max_metric_regression
                .is_some_and(|limit| !limit.is_finite())
        {
            return Err("research objective values must be finite numbers".into());
        }
        if self.metrics.iter().any(|metric| metric.weight <= 0.0)
            || self.min_improvement < 0.0
            || self.complexity_penalty < 0.0
            || self.max_metric_regression.is_some_and(|limit| limit <= 0.0)
        {
            return Err(
                "objective weights and regression limits must be positive and penalties non-negative"
                    .into(),
            );
        }
        let mut names = HashSet::new();
        if !self.metrics.iter().all(|metric| names.insert(&metric.name)) {
            return Err("objective metric names must be unique".into());
        }
        names.clear();
        if !self.hard_checks.iter().all(|name| names.insert(name)) {
            return Err("hard check names must be unique".into());
        }
        Ok(())
    }
}

fn optional_number<'de, D: Deserializer<'de>>(input: D) -> Result<Option<f64>, D::Error> {
    Ok(Option::<Finite>::deserialize(input)?.map(|value| value.0))
}

fn saved_metrics<'de, D: Deserializer<'de>>(input: D) -> Result<IndexMap<String, f64>, D::Error> {
    Ok(IndexMap::<String, Finite>::deserialize(input)?
        .into_iter()
        .map(|(name, value)| (name, value.0))
        .collect())
}

fn evidence_number<'de, D: Deserializer<'de>>(input: D) -> Result<f64, D::Error> {
    numeric_scalar(&Value::deserialize(input)?)
        .ok_or_else(|| de::Error::custom("expected a number"))
}

fn evidence_metrics<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<IndexMap<String, f64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(transparent)]
    struct Measurement(#[serde(deserialize_with = "evidence_number")] f64);

    Ok(IndexMap::<String, Measurement>::deserialize(input)?
        .into_iter()
        .map(|(name, value)| (name, value.0))
        .collect())
}

/// Comparable champion and challenger measurements from the same evaluation.
#[derive(Debug, Deserialize)]
pub struct EpochEvidence {
    #[serde(deserialize_with = "evidence_metrics")]
    pub champion_metrics: IndexMap<String, f64>,
    #[serde(deserialize_with = "evidence_metrics")]
    pub challenger_metrics: IndexMap<String, f64>,
    pub checks: Vec<ExperimentCheck>,
    #[serde(default, deserialize_with = "evidence_number")]
    pub champion_complexity: f64,
    #[serde(default, deserialize_with = "evidence_number")]
    pub challenger_complexity: f64,
}

/// Recorded inputs and results needed to reproduce a challenger evaluation.
#[derive(Debug, Deserialize, Serialize)]
pub struct EpochEvaluation {
    #[serde(deserialize_with = "saved_metrics")]
    pub champion_metrics: IndexMap<String, f64>,
    #[serde(deserialize_with = "saved_metrics")]
    pub challenger_metrics: IndexMap<String, f64>,
    #[serde(deserialize_with = "saved_metrics")]
    pub per_metric_improvement: IndexMap<String, f64>,
    #[serde(deserialize_with = "finite_float")]
    pub weighted_improvement: f64,
    #[serde(deserialize_with = "finite_float")]
    pub complexity_cost: f64,
    #[serde(default, deserialize_with = "optional_number")]
    pub champion_complexity: Option<f64>,
    #[serde(default, deserialize_with = "optional_number")]
    pub challenger_complexity: Option<f64>,
    #[serde(deserialize_with = "finite_float")]
    pub objective_gain: f64,
    #[serde(deserialize_with = "saved_flag")]
    pub hard_checks_passed: bool,
    #[serde(default = "guard_passed", deserialize_with = "saved_flag")]
    pub regression_guard_passed: bool,
    #[serde(deserialize_with = "saved_flag")]
    pub promotion_eligible: bool,
}

fn saved_flag<'de, D: Deserializer<'de>>(input: D) -> Result<bool, D::Error> {
    let value = Value::deserialize(input)?;
    match numeric_scalar(&value) {
        Some(1.0) => return Ok(true),
        Some(0.0) => return Ok(false),
        _ => {}
    }
    match value.as_str().map(str::to_ascii_lowercase).as_deref() {
        Some("1" | "true" | "t" | "yes" | "y" | "on") => Ok(true),
        Some("0" | "false" | "f" | "no" | "n" | "off") => Ok(false),
        _ => Err(de::Error::custom("expected a boolean flag")),
    }
}

fn guard_passed() -> bool {
    true
}

impl EpochEvaluation {
    fn validate(&self) -> Result<(), String> {
        if self
            .champion_metrics
            .values()
            .chain(self.challenger_metrics.values())
            .chain(self.per_metric_improvement.values())
            .copied()
            .chain([
                self.weighted_improvement,
                self.complexity_cost,
                self.objective_gain,
            ])
            .any(|value| !value.is_finite())
        {
            return Err("epoch evaluation requires finite numbers".into());
        }
        validate_complexity(
            self.champion_complexity.unwrap_or_default(),
            self.challenger_complexity.unwrap_or_default(),
        )
    }
}

fn validate_complexity(champion: f64, challenger: f64) -> Result<(), String> {
    if [champion, challenger]
        .into_iter()
        .any(|value| !value.is_finite() || value < 0.0)
    {
        return Err("champion and challenger complexity must be finite and non-negative".into());
    }
    Ok(())
}

/// Where an epoch is in the research and review process.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EpochStatus {
    #[default]
    Generated,
    Evaluated,
    Discarded,
    Proposed,
    Promoted,
}

impl EpochStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Generated => "generated",
            Self::Evaluated => "evaluated",
            Self::Discarded => "discarded",
            Self::Proposed => "proposed",
            Self::Promoted => "promoted",
        }
    }
}

/// A saved hypothesis, its checks and optional evaluation.
#[derive(Debug, Deserialize, Serialize)]
pub struct ResearchEpoch {
    #[serde(default = "version_one", deserialize_with = "saved_version")]
    pub schema_version: i64,
    pub epoch_id: String,
    pub created: String,
    #[serde(default)]
    pub status: EpochStatus,
    pub hypothesis: String,
    pub champion_id: String,
    pub challenger_id: String,
    #[serde(default)]
    pub memory_sources: Vec<String>,
    #[serde(default)]
    pub files_changed: Vec<String>,
    #[serde(default)]
    pub training_periods: Vec<String>,
    #[serde(default)]
    pub holdout_periods: Vec<String>,
    #[serde(default)]
    pub checks: Vec<ExperimentCheck>,
    pub evaluation: Option<EpochEvaluation>,
    #[serde(default)]
    pub notes: String,
}

pub(crate) fn check_epoch_id(id: &str) -> Result<(), String> {
    let mut bytes = id.bytes();
    let lower_or_digit = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    if !bytes.next().is_some_and(lower_or_digit)
        || !bytes.all(|byte| lower_or_digit(byte) || b"._-".contains(&byte))
    {
        return Err("invalid epoch_id".into());
    }
    Ok(())
}

impl ResearchEpoch {
    pub(crate) fn validate(&self) -> Result<(), String> {
        check_epoch_id(&self.epoch_id)?;
        named_checks(&self.checks)?;
        if let Some(evaluation) = &self.evaluation {
            evaluation.validate()?;
        }
        if self.status == EpochStatus::Generated {
            return Ok(());
        }
        let evaluation = self
            .evaluation
            .as_ref()
            .ok_or_else(|| format!("{} epochs require an evaluation", self.status.label()))?;
        if matches!(self.status, EpochStatus::Proposed | EpochStatus::Promoted) {
            if !evaluation.promotion_eligible {
                return Err("only promotion-eligible epochs may be proposed or promoted".into());
            }
            let holdout: HashSet<_> = self
                .holdout_periods
                .iter()
                .map(|period| period.trim_matches(space))
                .filter(|period| !period.is_empty())
                .collect();
            if holdout.is_empty() {
                return Err("proposed or promoted epochs require a holdout period".into());
            }
            if self
                .training_periods
                .iter()
                .any(|period| holdout.contains(period.trim_matches(space)))
            {
                return Err("training and holdout periods must not overlap".into());
            }
        }
        Ok(())
    }
}

fn named_checks(checks: &[ExperimentCheck]) -> Result<HashMap<&str, CheckResult>, String> {
    let results: HashMap<_, _> = checks
        .iter()
        .map(|check| (check.name.as_str(), check.result))
        .collect();
    if results.len() != checks.len() {
        return Err("check names must be unique".into());
    }
    Ok(results)
}

impl MetricObjective {
    fn raw_improvement(&self, champion: f64, challenger: f64) -> Result<f64, String> {
        if !champion.is_finite() || !challenger.is_finite() {
            return Err(format!(
                "metric {} requires finite numbers",
                quote(&self.name)
            ));
        }
        let (start, end) = match self.direction {
            MetricDirection::Lower => (champion, challenger),
            MetricDirection::Higher => (challenger, champion),
        };
        let change = start - end;
        let raw = if champion == 0.0 {
            if change == 0.0 { 0.0 } else { change.signum() }
        } else if change.is_finite() {
            change / champion.abs()
        } else {
            // Finite opposite-sign operands can overflow before division.
            let baseline = champion.abs();
            start / baseline - end / baseline
        };
        if !raw.is_finite() {
            return Err(format!(
                "metric {} improvement must be finite",
                quote(&self.name)
            ));
        }
        Ok(raw)
    }
}

impl ResearchObjective {
    fn check_evidence(&self, evidence: &EpochEvidence) -> Result<bool, String> {
        let missing: Vec<_> = self
            .metrics
            .iter()
            .map(|metric| metric.name.as_str())
            .filter(|name| {
                !evidence.champion_metrics.contains_key(*name)
                    || !evidence.challenger_metrics.contains_key(*name)
            })
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "missing objective metrics: {}",
                quoted_list(missing)
            ));
        }
        let check_results = named_checks(&evidence.checks)?;
        let missing_checks: Vec<_> = self
            .hard_checks
            .iter()
            .map(String::as_str)
            .filter(|name| !check_results.contains_key(name))
            .collect();
        if !missing_checks.is_empty() {
            return Err(format!(
                "missing hard checks: {}",
                quoted_list(missing_checks)
            ));
        }
        validate_complexity(evidence.champion_complexity, evidence.challenger_complexity)?;
        Ok(self
            .hard_checks
            .iter()
            .all(|name| check_results[name.as_str()] == CheckResult::Pass))
    }

    fn weight_scale(&self) -> (f64, f64) {
        let weights = || self.metrics.iter().map(|metric| metric.weight);
        let mut total_weight = score::sum(weights());
        let mut scale = 1.0;
        if !total_weight.is_finite() {
            scale = weights().fold(0.0_f64, f64::max);
            total_weight = score::sum(weights().map(|weight| weight / scale));
        }
        (scale, total_weight)
    }
}

/// Compare a challenger with a champion using the objective's weighted improvement.
///
/// # Errors
///
/// Returns an error for invalid objectives, incomplete checks or non-finite evidence.
pub fn evaluate_challenger(
    objective: &ResearchObjective,
    evidence: EpochEvidence,
) -> Result<EpochEvaluation, String> {
    objective.validate()?;
    let hard_checks_passed = objective.check_evidence(&evidence)?;
    let EpochEvidence {
        champion_metrics,
        challenger_metrics,
        champion_complexity,
        challenger_complexity,
        ..
    } = evidence;
    let (scale, total_weight) = objective.weight_scale();
    let mut per_metric_improvement = IndexMap::with_capacity(objective.metrics.len());
    let mut weighted_improvement = 0.0;
    let mut regression_guard_passed = true;
    for metric in &objective.metrics {
        let champion = champion_metrics[&metric.name];
        let challenger = challenger_metrics[&metric.name];
        let raw = metric.raw_improvement(champion, challenger)?;
        if objective
            .max_metric_regression
            .is_some_and(|limit| raw < -limit)
        {
            regression_guard_passed = false;
        }
        let improvement = raw.clamp(-1.0, 1.0);
        per_metric_improvement.insert(metric.name.clone(), improvement);
        weighted_improvement += ((metric.weight / scale) / total_weight) * improvement;
    }
    let complexity_cost =
        objective.complexity_penalty * (challenger_complexity - champion_complexity).max(0.0);
    let objective_gain = weighted_improvement - complexity_cost;
    let evaluation = EpochEvaluation {
        champion_metrics,
        challenger_metrics,
        per_metric_improvement,
        weighted_improvement,
        complexity_cost,
        champion_complexity: Some(champion_complexity),
        challenger_complexity: Some(challenger_complexity),
        objective_gain,
        hard_checks_passed,
        regression_guard_passed,
        promotion_eligible: hard_checks_passed
            && regression_guard_passed
            && objective_gain >= objective.min_improvement,
    };
    evaluation.validate()?;
    Ok(evaluation)
}
