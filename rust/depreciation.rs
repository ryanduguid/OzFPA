use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::{
    depreciation_amount::{CentsError, Decimal, DecimalError},
    depreciation_json::{self as json, Object},
    inputs::parse,
    monthly::month_start,
};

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

fn parse_evidence(path: &Path, text: &str) -> Result<DepreciationEvidence, String> {
    let at_source = |message: String| format!("{}: {message}", path.display());
    let text = json::legacy_constants(text);
    let (calc, digest) = checked_calculation(path, &text)?;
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

/// The four reported amounts, their gap and the outcome of the tolerance check.
/// Amounts are decimal strings so scale and cents survive serialisation.
#[derive(Debug, Serialize)]
pub struct MovementCheck {
    pub opening: String,
    pub additions: String,
    pub depreciation: String,
    pub closing: String,
    pub gap: String,
    pub closes: bool,
    pub reasons: Vec<String>,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MovementConfig {
    opening: String,
    additions: String,
    depreciation: String,
    closing: String,
    tolerance: Option<String>,
}

/// Reconcile asset movement from exact decimal strings in a YAML or JSON object.
///
/// The default tolerance is $0.01. Each operation uses 28 significant digits
/// with ties to even.
pub fn asset_movement(config: &str) -> Result<MovementCheck, String> {
    let input: MovementConfig =
        parse(config).map_err(|error| format!("asset movement: {error}"))?;
    let decimal = |text: &str, field: &str| {
        Decimal::parse(text).map_err(|_| format!("{field} must be a finite decimal"))
    };
    let opening = decimal(&input.opening, "opening")?;
    let additions = decimal(&input.additions, "additions")?;
    let depreciation = decimal(&input.depreciation, "depreciation")?;
    let closing = decimal(&input.closing, "closing")?;
    let tolerance = decimal(input.tolerance.as_deref().unwrap_or("0.01"), "tolerance")?;
    let (gap, reason) = reconcile(
        [&opening, &additions, &depreciation, &closing],
        &tolerance,
        false,
    )?;
    Ok(MovementCheck {
        opening: opening.to_string(),
        additions: additions.to_string(),
        depreciation: depreciation.to_string(),
        closing: closing.to_string(),
        gap: gap.to_string(),
        closes: reason.is_none(),
        reasons: reason.into_iter().collect(),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleConfig {
    months: Vec<String>,
    purchases: Option<Vec<Purchase>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Purchase {
    month: String,
    amount: f64,
}

/// One forecast month with asset purchase cash flows and depreciation expenses.
#[derive(Debug, Serialize)]
pub struct DepreciationMonth {
    pub month: String,
    #[serde(serialize_with = "json::forecast_float")]
    pub depreciation_expense: f64,
    #[serde(serialize_with = "json::forecast_float")]
    pub asset_purchases: f64,
    #[serde(serialize_with = "json::forecast_float")]
    pub cash_effect: f64,
    #[serde(serialize_with = "json::forecast_float")]
    pub profit_effect: f64,
}

/// Spread an evidenced charge in whole cents across the given months.
///
/// Extra cents go to the first rows in the supplied order. Purchases outside
/// those months are refused, and only purchases contribute to the cash effect.
pub fn depreciation_schedule(
    evidence: &DepreciationEvidence,
    config: &str,
) -> Result<Vec<DepreciationMonth>, String> {
    let input: ScheduleConfig =
        parse(config).map_err(|error| format!("depreciation schedule: {error}"))?;
    if !evidence.usable() {
        return Err(format!(
            "{}: this evidence cannot support a figure, so there is nothing to spread, and a refusal is not a nil amount. {}",
            evidence.label,
            evidence.refusal_reasons.join("; ")
        ));
    }
    let count = input.months.len();
    if count == 0 {
        return Err("no months to spread the charge across".into());
    }
    for month in &input.months {
        month_start(month)?;
    }
    let charge = evidence
        .charge
        .as_ref()
        .expect("usable evidence has a charge");
    let label = &evidence.label;
    if !charge.to_string().parse::<f64>().is_ok_and(f64::is_finite) {
        return Err(format!(
            "{label}: charge {charge} is outside the range a forecast series can carry."
        ));
    }
    let cents = charge.cents().map_err(|error| match error {
        CentsError::TooWide => {
            format!("{label}: charge {charge} has too many digits to spread in cents")
        }
        CentsError::Fractional => format!("{label}: charge {charge} is not a whole-cent amount"),
    })?;
    let regular = cents / count as i128;
    let extra = (cents % count as i128).unsigned_abs() as usize;
    let regular_amount = forecast_value(regular, label)?;
    let leading_amount = if extra == 0 {
        regular_amount
    } else {
        forecast_value(regular + cents.signum(), label)?
    };
    let purchases = align_purchases(
        &input.months,
        input.purchases.as_deref().unwrap_or_default(),
    )?;
    Ok(input
        .months
        .into_iter()
        .zip(purchases)
        .enumerate()
        .map(|(index, (month, purchase))| {
            let depreciation = if index < extra {
                leading_amount
            } else {
                regular_amount
            };
            DepreciationMonth {
                month,
                depreciation_expense: depreciation,
                asset_purchases: purchase,
                cash_effect: -purchase,
                profit_effect: -depreciation,
            }
        })
        .collect())
}

fn forecast_value(cents: i128, label: &str) -> Result<f64, String> {
    let number = format!("{cents}e-2");
    let exact = Decimal::parse(&number).expect("signed whole cents");
    let value: f64 = number.parse().expect("signed whole cents");
    let shortest = Decimal::parse(&json::float_text(value)).expect("finite monthly charge");
    let fixed = Decimal::parse(&format!("{value:.2}")).expect("finite monthly charge");
    if shortest.same_value(&exact) && fixed.same_value(&exact) {
        Ok(value)
    } else {
        Err(format!(
            "{label}: the forecast series cannot preserve whole cents for a monthly charge of {exact}."
        ))
    }
}

fn align_purchases(months: &[String], purchases: &[Purchase]) -> Result<Vec<f64>, String> {
    for purchase in purchases {
        month_start(&purchase.month)?;
        if !purchase.amount.is_finite() {
            return Err(format!(
                "asset purchases for {} must be finite",
                purchase.month
            ));
        }
    }
    let month_set: BTreeSet<_> = months.iter().collect();
    let outside: BTreeSet<_> = purchases
        .iter()
        .map(|purchase| &purchase.month)
        .filter(|month| !month_set.contains(month))
        .collect();
    if let Some(first) = outside.first() {
        return Err(format!(
            "{} asset purchase(s) fall outside the schedule's months, first Period('{first}', 'M'); pass purchases indexed by the schedule's periods",
            outside.len()
        ));
    }
    if purchases.iter().map(|purchase| &purchase.month).eq(months) {
        return Ok(purchases.iter().map(|purchase| purchase.amount).collect());
    }
    let by_month: BTreeMap<_, _> = purchases
        .iter()
        .map(|purchase| (&purchase.month, purchase.amount))
        .collect();
    if by_month.len() != purchases.len() {
        return Err("cannot reindex on an axis with duplicate labels".into());
    }
    Ok(months
        .iter()
        .map(|month| by_month.get(month).copied().unwrap_or_default())
        .collect())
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
