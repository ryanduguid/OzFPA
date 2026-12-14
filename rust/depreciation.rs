use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::Serialize;
use serde_json::value::RawValue;

use crate::{
    depreciation_amount::{Decimal, DecimalError},
    depreciation_json::{self as json, Object},
};

#[path = "depreciation_schedule.rs"]
mod schedule;

#[cfg(test)]
use schedule::forecast_value;
pub use schedule::{DepreciationMonth, MovementCheck, asset_movement, depreciation_schedule};

/// The checked evidence and the producer's validation findings.
#[derive(Debug, Serialize)]
pub struct DepreciationEvidence {
    label: String,
    calculator: String,
    period: String,
    status: String,
    opening: Option<Decimal>,
    closing: Option<Decimal>,
    charge: Option<Decimal>,
    additions: Option<Decimal>,
    advisory_notes: Vec<String>,
    source_path: PathBuf,
    calculation_sha256: String,
    synthetic_input: bool,
    accepted: bool,
    findings: Vec<String>,
    usable: bool,
    blocking_findings: Vec<String>,
    refusal_reasons: Vec<String>,
}

impl DepreciationEvidence {
    /// Whether the record supports a depreciation forecast.
    pub fn usable(&self) -> bool {
        self.usable
    }

    /// The recorded status, findings and balance gaps that prevent use.
    pub fn refusal_reasons(&self) -> &[String] {
        &self.refusal_reasons
    }
    pub(super) fn label(&self) -> &str {
        &self.label
    }

    pub(super) fn charge(&self) -> Option<&Decimal> {
        self.charge.as_ref()
    }
}

fn object<'a>(value: Option<&'a RawValue>, field: &str) -> Result<Object<'a>, String> {
    match json::kind(value) {
        "NoneType" => Ok(Object::new()),
        "dict" => serde_json::from_str(json::raw(value)).map_err(|error| error.to_string()),
        kind => Err(format!("{field} is {kind}, not an object.")),
    }
}

fn strings(value: Option<&RawValue>, field: &str) -> Result<Vec<String>, String> {
    match json::kind(value) {
        "NoneType" => Ok(Vec::new()),
        "list" => {
            let raw: Vec<&RawValue> =
                serde_json::from_str(json::raw(value)).map_err(|error| error.to_string())?;
            raw.into_iter()
                .enumerate()
                .map(|(index, item)| {
                    json::string(Some(item)).ok_or_else(|| {
                        format!(
                            "{field}[{index}] is {}, not a string.",
                            json::kind(Some(item))
                        )
                    })
                })
                .collect()
        }
        kind => Err(format!("{field} is {kind}, not an array.")),
    }
}

fn amount(value: Option<&RawValue>, field: &str) -> Result<Option<Decimal>, String> {
    if json::raw(value) == "null" {
        return Ok(None);
    }
    let text = json::string(value).ok_or_else(|| {
        format!(
            "{field} is {}, not a decimal string. A JSON number has already lost whatever the calculator meant by it.",
            json::kind(value),
        )
    })?;
    Decimal::parse(&text)
        .map(Some)
        .map_err(|error| match error {
            DecimalError::Syntax => format!("{field} is not a decimal: {}", json::quote(&text)),
            DecimalError::NonFinite => format!("{field} is not finite"),
        })
}

fn metadata(value: Option<&RawValue>, fallback: &str) -> String {
    if json::truthy(value) {
        json::describe(value, false)
    } else {
        fallback.into()
    }
}

/// Verify and read current or legacy calculation evidence from a local file.
///
/// Invalid schema, digest or field types return an error. A well-formed
/// rejected calculation returns its findings and has [DepreciationEvidence::usable] false.
pub fn load_depreciation_evidence(path: &Path) -> Result<DepreciationEvidence, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("{} could not be read: {error}", path.display()))?;
    parse_evidence(path, &text)
}

fn evidence_sections<'a>(
    calc: &Object<'a>,
    path: &Path,
) -> Result<(Object<'a>, Object<'a>, Object<'a>), String> {
    let at_source = |message: String| format!("{}: {message}", path.display());
    let call = object(calc.get("call").copied(), "calculation.call").map_err(at_source)?;
    let normalised =
        object(calc.get("normalised").copied(), "calculation.normalised").map_err(at_source)?;
    let values = object(
        normalised.get("values").copied(),
        "calculation.normalised.values",
    )
    .map_err(at_source)?;
    let upstream =
        object(calc.get("upstream").copied(), "calculation.upstream").map_err(at_source)?;
    Ok((call, values, upstream))
}

fn parse_evidence(path: &Path, text: &str) -> Result<DepreciationEvidence, String> {
    let at_source = |message: String| format!("{}: {message}", path.display());
    let text = json::legacy_constants(text);
    let (calc, digest) = checked_calculation(path, &text)?;
    let (call, values, upstream) = evidence_sections(&calc, path)?;
    let advisory_notes = advisory_notes(&upstream).map_err(at_source)?;
    let (accepted, findings, synthetic_input) = validation(&calc).map_err(at_source)?;
    let status = metadata(call.get("status").copied(), "UNKNOWN");
    let figures = reported_figures(&values, upstream.get("response").copied(), &status, path)?;
    let movement_refusal = movement_refusal(&figures);
    let [opening, additions, charge, closing] = figures;
    let blocking_findings: Vec<_> = findings
        .iter()
        .filter(|item| !item.starts_with("note:"))
        .cloned()
        .collect();
    let refusal_reasons = refusal_reasons(
        &status,
        charge.is_some(),
        accepted,
        &blocking_findings,
        movement_refusal,
    );

    Ok(DepreciationEvidence {
        label: metadata(
            calc.get("label").copied(),
            &path.file_stem().unwrap_or_default().to_string_lossy(),
        ),
        calculator: metadata(call.get("calculator").copied(), ""),
        period: metadata(call.get("period").copied(), ""),
        status,
        opening,
        closing,
        charge,
        additions,
        advisory_notes,
        source_path: path.into(),
        calculation_sha256: digest,
        synthetic_input,
        accepted,
        findings,
        usable: refusal_reasons.is_empty(),
        blocking_findings,
        refusal_reasons,
    })
}

fn checked_calculation<'a>(path: &Path, text: &'a str) -> Result<(Object<'a>, String), String> {
    let source = path.display();
    let at_source = |message: String| format!("{source}: {message}");
    let raw: &RawValue = serde_json::from_str(text)
        .map_err(|error| format!("{source} is not valid JSON: {error}"))?;
    let record = if json::kind(Some(raw)) == "dict" {
        object(Some(raw), "evidence").map_err(at_source)?
    } else {
        Object::new()
    };
    let schema = record.get("schema").copied();
    if !json::schema_supported(schema) {
        return Err(at_source(format!(
            "evidence schema {} is not one this pack reads (calculation-evidence/1).",
            json::describe(schema, true)
        )));
    }
    let Some(&calculation) = record
        .get("calculation")
        .filter(|raw| json::kind(Some(raw)) == "dict")
    else {
        return Err(at_source("no calculation block.".into()));
    };
    let digest = json::digest(calculation).map_err(|error| {
        at_source(format!(
            "the calculation block cannot be canonicalised: {error}"
        ))
    })?;
    let recorded = record.get("calculation_sha256").copied();
    if json::string(recorded).as_ref() != Some(&digest) {
        return Err(at_source(format!(
            "calculation_sha256 {} does not match the calculation block ({digest}). The file has changed since it was produced.",
            json::describe(recorded, false)
        )));
    }

    let calc = object(Some(calculation), "calculation").map_err(at_source)?;
    let schema = calc.get("schema").copied();
    if !json::schema_supported(schema) {
        return Err(at_source(format!(
            "the calculation block names schema {}, not one this pack reads.",
            json::describe(schema, true)
        )));
    }
    Ok((calc, digest))
}

fn advisory_notes(upstream: &Object<'_>) -> Result<Vec<String>, String> {
    let advisory = object(
        upstream.get("advisory").copied(),
        "calculation.upstream.advisory",
    )?;
    let mut advisory_notes = strings(
        advisory.get("notes").copied(),
        "calculation.upstream.advisory.notes",
    )?;
    let statement = advisory.get("disclaimer").copied();
    match json::kind(statement) {
        "NoneType" => {}
        "str" => {
            if let Some(text) = json::string(statement).filter(|text| !text.trim().is_empty()) {
                advisory_notes.push(text.trim().into());
            }
        }
        kind => {
            return Err(format!(
                "calculation.upstream.advisory.disclaimer is {kind}, not a string."
            ));
        }
    }
    Ok(advisory_notes)
}

fn validation(calc: &Object<'_>) -> Result<(bool, Vec<String>, bool), String> {
    let validation = object(calc.get("validation").copied(), "calculation.validation")?;
    let verdict = validation.get("accepted").copied();
    if json::kind(verdict) != "bool" {
        return Err(format!(
            "calculation.validation.accepted is {}, not a boolean. Nothing in the file says whether the producer accepted the response.",
            json::kind(verdict)
        ));
    }
    let accepted = json::raw(verdict) == "true";
    let findings = strings(
        validation.get("findings").copied(),
        "calculation.validation.findings",
    )?;
    let synthetic_input = match calc.get("synthetic_input").copied() {
        None => false,
        Some(flag) if json::kind(Some(flag)) == "bool" => flag.get() == "true",
        flag => {
            return Err(format!(
                "calculation.synthetic_input is {}, not a boolean.",
                json::kind(flag)
            ));
        }
    };

    Ok((accepted, findings, synthetic_input))
}

fn reported_figures(
    values: &Object<'_>,
    response: Option<&RawValue>,
    status: &str,
    path: &Path,
) -> Result<[Option<Decimal>; 4], String> {
    const FIELDS: [&str; 4] = ["opening_wdv", "cost_additions", "range_dep", "closing_wdv"];
    let [opening, additions, charge, closing] =
        FIELDS.map(|field| amount(values.get(field).copied(), field));
    let mut figures = [opening?, additions?, charge?, closing?];
    let at_source = |message: String| format!("{}: {message}", path.display());
    if status == "COMPUTED" && json::kind(response) == "dict" {
        let response = object(response, "calculation.upstream.response").map_err(at_source)?;
        if response.contains_key("cost_additions") {
            for (field, normalised) in FIELDS.into_iter().zip(&mut figures) {
                let reported = amount(response.get(field).copied(), &format!("upstream {field}"))?;
                if field == "cost_additions" && normalised.is_none() {
                    *normalised = reported;
                } else if !amounts_agree(normalised.as_ref(), reported.as_ref()) {
                    return Err(at_source(format!(
                        "the upstream and normalised {field} figures do not agree"
                    )));
                }
            }
        }
    }

    Ok(figures)
}

fn refusal_reasons(
    status: &str,
    has_charge: bool,
    accepted: bool,
    blocking_findings: &[String],
    movement: Option<String>,
) -> Vec<String> {
    let mut refusal_reasons = Vec::new();
    if status != "COMPUTED" {
        refusal_reasons.push(format!(
            "the recorded call status is {status}, not COMPUTED"
        ));
    }
    if !has_charge {
        refusal_reasons.push("the record carries no range_dep charge".into());
    }
    if !accepted {
        refusal_reasons
            .push("the producer's own validation block did not accept the response".into());
    }
    refusal_reasons.extend(
        blocking_findings
            .iter()
            .map(|item| format!("producer finding: {item}")),
    );
    refusal_reasons.extend(movement);
    refusal_reasons
}

fn movement_refusal(figures: &[Option<Decimal>; 4]) -> Option<String> {
    let [opening, additions, charge, closing] = figures;
    let additions = additions.as_ref()?;
    let (Some(opening), Some(charge), Some(closing)) = (opening, charge, closing) else {
        return Some("provider additions need opening, closing and depreciation figures".into());
    };
    if additions.is_negative() || charge.is_negative() {
        return Some("provider additions and depreciation must be non-negative".into());
    }
    match reconcile(
        [opening, additions, charge, closing],
        &Decimal::zero(),
        true,
    ) {
        Ok((_, reason)) => reason,
        Err(_) => Some("provider movement exceeds the supported decimal range".into()),
    }
}

fn amounts_agree(left: Option<&Decimal>, right: Option<&Decimal>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left.same_value(right),
        (None, None) => true,
        _ => false,
    }
}

fn reconcile(
    [opening, additions, depreciation, closing]: [&Decimal; 4],
    tolerance: &Decimal,
    exact: bool,
) -> Result<(Decimal, Option<String>), String> {
    let (gross, rounded_gross) = opening.add(additions)?;
    let (expected, rounded_expected) = gross.subtract(depreciation)?;
    let (gap, rounded_gap) = closing.subtract(&expected)?;
    if exact && (rounded_gross || rounded_expected || rounded_gap) {
        return Err("Inexact".into());
    }
    let reason = (!gap.abs_le(tolerance)).then(|| format!(
        "movement does not close: opening {opening} plus additions {additions} less depreciation {depreciation} is {expected}, against a closing balance of {closing}, a gap of {gap}. No addition has been derived to close it."
    ));
    Ok((gap, reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../pyfpa/au/fixtures/depreciation-evidence-lumbridge.json");
    const REFUSED: &str =
        include_str!("../pyfpa/au/fixtures/depreciation-evidence-unreconciled.json");

    #[test]
    fn evidence_keeps_the_last_verdict_and_checks_only_the_sealed_block() {
        let path = Path::new("evidence.json");
        let outer = FIXTURE.replacen('{', r#"{"unused":NaN,"#, 1).replacen(
            r#""accepted": true"#,
            r#""accepted": false, "accepted": true"#,
            1,
        );
        let checked = parse_evidence(path, &outer).unwrap();
        assert!(checked.usable());
        assert!(checked.synthetic_input);
        assert_eq!(checked.advisory_notes.len(), 2);
        assert_eq!(checked.charge.unwrap().to_string(), "6049.32");

        let inner = FIXTURE.replacen(r#""calculation": {"#, r#""calculation": {"unused":NaN,"#, 1);
        assert!(
            parse_evidence(path, &inner)
                .unwrap_err()
                .contains("cannot be canonicalised")
        );
        let tampered = FIXTURE.replacen("6049.32", "6049.33", 1);
        assert!(
            parse_evidence(path, &tampered)
                .unwrap_err()
                .contains("does not match")
        );
        let refused = parse_evidence(path, REFUSED).unwrap();
        assert!(!refused.usable());
        assert!(!refused.refusal_reasons().is_empty());
    }

    #[test]
    fn reversal_spreads_whole_cents_in_input_order_and_purchases_stay_in_cash() {
        let block = r#"{
            "schema": "lodgeit-calculation-evidence/1", "label": "Fabricated reversal",
            "call": {"status": "COMPUTED"}, "validation": {"accepted": true},
            "normalised": {"values": {"range_dep": "-100.00"}}
        }"#;
        let raw = serde_json::from_str(block).unwrap();
        let sealed = format!(
            r#"{{"schema":"lodgeit-calculation-evidence/1","calculation":{block},"calculation_sha256":"{}"}}"#,
            json::digest(raw).unwrap(),
        );
        let evidence = parse_evidence(Path::new("reversal.json"), &sealed).unwrap();
        let config =
            "months: [2026-12, 2026-10, 2026-11]\npurchases: [{month: 2026-10, amount: 50.0}]";
        let rows = depreciation_schedule(&evidence, config).unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row.depreciation_expense)
                .collect::<Vec<_>>(),
            [-33.34, -33.33, -33.33]
        );
        assert_eq!(rows[0].month, "2026-12");
        assert_eq!(rows[1].asset_purchases, 50.0);
        assert_eq!(rows[1].cash_effect, -50.0);
        assert_eq!(rows[1].profit_effect, 33.33);
        assert!(
            depreciation_schedule(
                &evidence,
                &config.replace("month: 2026-10", "month: 2027-01")
            )
            .unwrap_err()
            .contains("fall outside")
        );
    }

    #[test]
    fn rejects_cents_lost_in_a_two_decimal_display() {
        let result = forecast_value(7_036_874_417_766_410, "Fabricated charge");
        assert_eq!(
            result.unwrap_err(),
            "Fabricated charge: the forecast series cannot preserve whole cents for a monthly charge of 70368744177664.10.",
        );
    }
}
