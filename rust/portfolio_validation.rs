//! Evaluate peer-derived assumptions against held-out workspaces.

use std::collections::BTreeSet;
use std::path::Path;

use indexmap::IndexMap;
use serde::Serialize;
use yaml_serde::Value;

use super::approval::attest_validation;
use super::approval::canonical_path_string;
use super::approval::prior_candidate_digest;
use super::approval::resolved_support;
use super::library::AttestedPriorValidation;
use super::{
    Portfolio, PriorCandidate, SelectedSnapshot, applied_overrides, assumption,
    recover_saved_actuals, with_client_snapshot,
};
use crate::{
    actuals::Amount,
    capital::precise_sum,
    inputs::parse_mapping,
    model::monthly_cashflow,
    monthly::aggregate,
    python_text::{decimal_digit, quote},
    score::{normalise, score},
};

/// Fitness check for one assumption across the selected business type.
#[derive(Debug, Serialize)]
pub struct PriorValidation {
    /// Average change in weighted error. Absent when any fold was unscorable.
    pub mean_delta: Option<f64>,
    pub n_folds: usize,
    /// At least two folds scored and the mean increase met the tolerance.
    pub validated: bool,
    pub refused_folds: usize,
}

struct Fold {
    value: f64,
    fitness: f64,
    assumptions: Value,
    actuals: IndexMap<String, f64>,
    weights: Vec<(String, f64)>,
}

impl Fold {
    fn from_snapshot(snapshot: SelectedSnapshot, value: f64) -> Option<Self> {
        let baseline = snapshot
            .saved
            .score
            .as_ref()
            .expect("selected scored snapshot");
        if !value.is_finite()
            || baseline.weights.len() != baseline.per_line.len()
            || baseline
                .weights
                .iter()
                .any(|(line, weight)| weight.0 < 0.0 || !baseline.per_line.contains_key(line))
        {
            return None;
        }
        let positive: Vec<_> = baseline
            .weights
            .iter()
            .filter(|(_, weight)| weight.0 > 0.0)
            .map(|(line, weight)| (line.as_str(), Amount::Float(weight.0)))
            .collect();
        let weights = normalise(&positive)
            .ok()?
            .into_iter()
            .map(|(line, weight)| (line.into(), weight))
            .collect();
        let actuals = recover_saved_actuals(&snapshot.saved).ok()?;
        if actuals.values().any(|&value| value == 0.0) {
            return None;
        }
        Some(Self {
            value,
            fitness: baseline.fitness.0,
            assumptions: snapshot.assumptions,
            actuals,
            weights,
        })
    }

    fn delta(self) -> Result<f64, String> {
        let forecast = monthly_cashflow(parse_mapping(self.assumptions)?)?;
        // A stored zero weight disables scoring, but its forecast still has to
        // yield a finite aggregate because it was a line in the original score.
        let predicted = aggregate(&forecast, self.actuals.keys().map(String::as_str), true)?;
        let weights: Vec<_> = self
            .weights
            .iter()
            .map(|(line, w)| (line.as_str(), *w))
            .collect();
        Ok(
            score(&weights, &|line| Ok((predicted[line], self.actuals[line])))?.fitness
                - self.fitness,
        )
    }
}

impl Portfolio {
    /// Reforecast each usable client with the median driver value from its peers.
    ///
    /// A dotted field uses its saved assumption or the first applied exact-path
    /// correction. Indexed and wildcard paths use applied exact-path corrections.
    /// Malformed saved records fail the check. Unusable baseline evidence is
    /// excluded before peer selection. A refused forecast fails the fitness
    /// check even if the tolerance is infinite. Use [`Self::validate_prior_candidate`]
    /// to obtain an attested result for practitioner-approved library promotion.
    ///
    /// # Errors
    ///
    /// Returns an error for unsafe or invalid saved records, an unresolvable
    /// override path or non-finite reduction arithmetic.
    pub fn validate_prior(
        &self,
        kind: &str,
        driver: &str,
        tolerance: f64,
    ) -> Result<PriorValidation, String> {
        let folds = self.prior_folds(kind, driver)?;
        score_folds(folds, driver, tolerance)
    }

    /// Validate a [`PriorCandidate`] across held-out peers and stamp the result
    /// with this process's ephemeral HMAC attestation when it passes.
    ///
    /// Refuses any candidate whose support references workspaces outside this
    /// portfolio's clients for `candidate.business_type` or whose value does not
    /// equal the median across usable clients.
    ///
    /// # Errors
    ///
    /// Returns an error if the candidate's support or median fails verification,
    /// computing the digest fails or running peer validation fails.
    pub fn validate_prior_candidate(
        &self,
        candidate: &PriorCandidate,
        tolerance: f64,
    ) -> Result<AttestedPriorValidation, String> {
        let mut known = BTreeSet::new();
        for client in self.of_type(&candidate.business_type) {
            known.insert(canonical_path_string(Path::new(&client.reference.path))?);
        }
        let missing = resolved_support(&candidate.support)?
            .into_iter()
            .filter(|path| !known.contains(path))
            .count();
        if missing > 0 {
            return Err(format!(
                "candidate support includes {missing} workspace(s) outside the \
                 validated client list, so the folds do not hold them out"
            ));
        }
        let candidate_digest = prior_candidate_digest(candidate)?;
        let folds = self.prior_folds(&candidate.business_type, candidate.driver)?;
        if folds.len() >= 2 {
            require_validated_median(candidate, &folds)?;
        }
        let result = score_folds(folds, candidate.driver, tolerance)?;
        let attestation = match result.mean_delta {
            Some(mean_delta) if result.validated && result.n_folds >= 2 => {
                attest_validation(&candidate_digest, result.n_folds, mean_delta)
            }
            _ => String::new(),
        };
        Ok(AttestedPriorValidation {
            mean_delta: result.mean_delta,
            n_folds: result.n_folds,
            validated: result.validated,
            refused_folds: result.refused_folds,
            candidate_digest,
            attestation,
        })
    }

    fn prior_folds(&self, kind: &str, driver: &str) -> Result<Vec<Fold>, String> {
        let mut folds = Vec::new();
        for client in self.of_type(kind) {
            let Some(directory) = &client.directory else {
                continue;
            };
            let fold = with_client_snapshot(directory, |memory, snapshot| {
                let value = applied_overrides(memory)?
                    .find(|change| change.path == driver)
                    .map(|change| change.value)
                    .or_else(|| assumption(&snapshot.assumptions, driver));
                Ok(value.and_then(|value| Fold::from_snapshot(snapshot, value)))
            })
            .map_err(|error| format!("{}: {error}", quote(&client.reference.path)))?;
            if let Some(Some(fold)) = fold {
                folds.push(fold);
            }
        }

        Ok(folds)
    }
}

fn score_folds(folds: Vec<Fold>, driver: &str, tolerance: f64) -> Result<PriorValidation, String> {
    let n_folds = folds.len();
    if n_folds < 2 {
        return Ok(PriorValidation {
            mean_delta: Some(0.0),
            n_folds,
            validated: false,
            refused_folds: 0,
        });
    }
    let peers = peer_medians(folds.iter().map(|fold| fold.value))?;
    let path = parse_driver_path(driver)?;
    let mut deltas = Vec::with_capacity(n_folds);
    for (mut fold, peer) in folds.into_iter().zip(peers) {
        apply_override(&mut fold.assumptions, &path, peer)
            .ok_or_else(|| format!("cannot apply override path {}", quote(driver)))?;
        if let Ok(delta) = fold.delta() {
            deltas.push(delta);
        }
    }
    let refused_folds = n_folds - deltas.len();
    let mean_delta = if refused_folds == 0 {
        Some(precise_sum(deltas, "validation mean delta")? / n_folds as f64)
    } else {
        None
    };
    Ok(PriorValidation {
        mean_delta,
        n_folds,
        validated: mean_delta.is_some_and(|mean| mean <= tolerance),
        refused_folds,
    })
}

fn require_validated_median(candidate: &PriorCandidate, folds: &[Fold]) -> Result<(), String> {
    let mut values: Vec<f64> = folds.iter().map(|fold| fold.value).collect();
    values.sort_by(|left, right| left.partial_cmp(right).expect("finite driver values"));
    let mid = values.len() / 2;
    let tested = if values.len().is_multiple_of(2) {
        (values[mid - 1] + values[mid]) / 2.0
    } else {
        values[mid]
    };
    if !tested.is_finite() {
        return Err("validation candidate median must be finite".to_owned());
    }
    if candidate.value != tested {
        return Err(format!(
            "candidate value {} is not the validated median {} across the {} usable clients",
            candidate.value,
            tested,
            values.len()
        ));
    }
    Ok(())
}

fn peer_medians(values: impl Iterator<Item = f64>) -> Result<Vec<f64>, String> {
    let mut ranked: Vec<_> = values.enumerate().collect();
    // Stable ordering preserves the signs of zeros when values compare equal.
    ranked.sort_by(|left, right| left.1.partial_cmp(&right.1).expect("finite driver values"));
    let population = ranked.len() - 1;
    let centre = population / 2;
    let mut medians = vec![0.0; ranked.len()];
    for (excluded, &(client, _)) in ranked.iter().enumerate() {
        let value_at = |rank: usize| ranked[rank + usize::from(rank >= excluded)].1;
        let peer = if population.is_multiple_of(2) {
            (value_at(centre - 1) + value_at(centre)) / 2.0
        } else {
            value_at(centre)
        };
        if !peer.is_finite() {
            return Err("validation peer median must be finite".into());
        }
        medians[client] = peer;
    }
    Ok(medians)
}

pub(super) enum Element {
    Field,
    Index(usize),
    All,
}

pub(super) fn parse_driver_path(path: &str) -> Result<Vec<(&str, Element)>, String> {
    path.split('.')
        .map(|segment| {
            let invalid = || format!("malformed override path segment {}", quote(segment));
            let (key, element) = if let Some((key, suffix)) = segment.split_once('[') {
                let index = suffix.strip_suffix(']').ok_or_else(invalid)?;
                let element = if index == "*" {
                    Element::All
                } else {
                    let number = index.chars().try_fold(0_usize, |acc, digit| {
                        let digit = decimal_digit(digit).to_digit(10)? as usize;
                        Some(acc.saturating_mul(10).saturating_add(digit))
                    });
                    Element::Index(number.filter(|_| !index.is_empty()).ok_or_else(invalid)?)
                };
                (key, element)
            } else {
                (segment, Element::Field)
            };
            if key.is_empty() || !key.chars().all(|ch| ch == '_' || ch.is_alphanumeric()) {
                return Err(invalid());
            }
            Ok((key, element))
        })
        .collect()
}

pub(super) fn apply_override(node: &mut Value, path: &[(&str, Element)], value: f64) -> Option<()> {
    let Some(((key, element), rest)) = path.split_first() else {
        let integer = value as u64;
        *node = if node.as_u64().is_some() && value == integer as f64 && value < u64::MAX as f64 {
            Value::from(integer)
        } else {
            Value::from(value)
        };
        return Some(());
    };
    let node = node.get_mut(*key)?;
    match element {
        Element::Field => apply_override(node, rest, value),
        Element::Index(index) => {
            apply_override(node.as_sequence_mut()?.get_mut(*index)?, rest, value)
        }
        Element::All => {
            let items = node.as_sequence_mut()?;
            if items.is_empty() {
                return None;
            }
            for item in items {
                apply_override(item, rest, value)?;
            }
            Some(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::peer_medians;

    #[test]
    fn sorting_once_matches_each_stable_peer_sort() {
        let subnormal = f64::from_bits(1);
        let values = [0.0, -0.0, 17.0, -3.0, 11.0, subnormal, -subnormal, 0.0];
        for size in 2..34 {
            for shift in 0..values.len() {
                let sample: Vec<_> = (0..size)
                    .map(|i| values[(i * 5 + shift) % values.len()])
                    .collect();
                let ranked = peer_medians(sample.iter().copied()).unwrap();
                for (held_out, actual) in ranked.into_iter().enumerate() {
                    let mut other = sample.clone();
                    other.remove(held_out);
                    other.sort_by(|a, b| a.partial_cmp(b).unwrap());
                    let centre = other.len() / 2;
                    let expected = if other.len().is_multiple_of(2) {
                        (other[centre - 1] + other[centre]) / 2.0
                    } else {
                        other[centre]
                    };
                    assert_eq!(actual.to_bits(), expected.to_bits(), "{sample:?}");
                }
            }
        }
        assert_eq!(
            peer_medians([f64::MAX; 2].into_iter()).unwrap(),
            [f64::MAX; 2]
        );
    }

    #[test]
    fn require_validated_median_rejects_overflowing_even_median() {
        use super::{Fold, PriorCandidate, require_validated_median};
        use indexmap::IndexMap;
        use yaml_serde::Value;
        let fold = || Fold {
            value: f64::MAX,
            fitness: 0.0,
            assumptions: Value::Null,
            actuals: IndexMap::new(),
            weights: Vec::new(),
        };
        let cand = PriorCandidate {
            business_type: "services".to_owned(),
            driver: "working_capital.dso_days",
            value: 1.0,
            support: Vec::new(),
            dispersion: 0.0,
        };
        let err = require_validated_median(&cand, &[fold(), fold()]).expect_err("overflow");
        assert!(err.contains("finite"));
    }
}
