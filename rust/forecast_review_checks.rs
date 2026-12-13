use super::*;

pub(super) fn check_identity(
    identity: Identity,
    positions: &BTreeMap<&str, usize>,
    periods: &[String],
    data: &[Vec<Option<Number>>],
    findings: &mut Vec<ForecastFinding>,
) {
    let column = identity.column;
    let code = format!(
        "FR-IDENTITY-{}",
        column.to_ascii_uppercase().replace('_', "-")
    );
    let names: Vec<_> = [column]
        .into_iter()
        .chain(identity.terms.iter().map(|&(name, _)| name))
        .collect();
    let Some(indices): Option<Vec<_>> = names
        .iter()
        .map(|name| positions.get(name).copied())
        .collect()
    else {
        findings.push(ForecastFinding::new(
            &code,
            ForecastReviewStatus::NotRun,
            None,
            format!(
                "{column} cannot be checked without one column each for {}",
                names.join(", ")
            ),
        ));
        return;
    };
    for (period, row) in periods.iter().zip(data) {
        let invalid: Vec<_> = names
            .iter()
            .zip(&indices)
            .filter_map(|(&name, &index)| row[index].is_none().then_some(name))
            .collect();
        if !invalid.is_empty() {
            findings.push(ForecastFinding::new(
                &code,
                ForecastReviewStatus::NotRun,
                Some(period),
                format!(
                    "{column} cannot be checked in {period}; not a finite number: {}",
                    invalid.join(", ")
                ),
            ));
            continue;
        }
        compare_identity(identity, &code, period, row, &indices, findings);
    }
}

fn compare_identity(
    identity: Identity,
    code: &str,
    period: &str,
    row: &[Option<Number>],
    indices: &[usize],
    findings: &mut Vec<ForecastFinding>,
) {
    let column = identity.column;
    let observed = row[indices[0]]
        .as_ref()
        .and_then(Number::finite)
        .expect("validated observed value");
    let mut operands = indices[1..]
        .iter()
        .map(|&index| row[index].as_ref().expect("validated input"));
    let first = operands.next().expect("identity has an input").clone();
    let expected = operands
        .zip(&identity.terms[1..])
        .try_fold(first, |running, (value, &(_, subtract))| {
            running.combine(value, subtract)
        })
        .and_then(|value| value.finite());
    match expected {
        None => findings.push(ForecastFinding::new(
            code,
            ForecastReviewStatus::NotRun,
            Some(period),
            format!("{column} cannot be checked in {period}; its inputs' arithmetic overflows"),
        )),
        Some(expected) if (observed - expected).abs() > TOLERANCE => {
            findings.push(ForecastFinding::mismatch(
                code,
                period,
                observed,
                expected,
                format!(
                    "{column} is {} in {period}; its inputs give {}",
                    dollars(observed),
                    dollars(expected)
                ),
            ))
        }
        Some(_) => {}
    }
}

pub(super) fn check_roll_forward(
    ordered: bool,
    positions: &BTreeMap<&str, usize>,
    periods: &[String],
    data: &[Vec<Option<Number>>],
    opening_cash: &Number,
    findings: &mut Vec<ForecastFinding>,
) {
    let code = "FR-CASH-ROLLFORWARD";
    let (Some(&closing), Some(&change)) = (
        positions.get(ROLL_FORWARD[0]),
        positions.get(ROLL_FORWARD[1]),
    ) else {
        missing_roll_forward(findings);
        return;
    };
    if !ordered {
        missing_roll_forward(findings);
        return;
    }
    let mut previous = Some(opening_cash);
    for (period, row) in periods.iter().zip(data) {
        let observed = row[closing].as_ref();
        let change = row[change].as_ref();
        match (previous, observed, change) {
            (Some(previous), Some(observed), Some(change)) => {
                let result = previous.clone().combine(change, false)
                    .and_then(|value| value.finite());
                let observed = observed.finite().expect("validated closing cash");
                match result {
                    None => findings.push(ForecastFinding::new(
                        code, ForecastReviewStatus::NotRun, Some(period),
                        format!("the cash roll-forward cannot be checked in {period}: opening cash plus the month's change overflows"),
                    )),
                    Some(expected) if (observed - expected).abs() > TOLERANCE => {
                        findings.push(ForecastFinding::mismatch(
                            code, period, observed, expected,
                            format!("closing cash is {} in {period}; opening cash plus the month's change gives {}", dollars(observed), dollars(expected)),
                        ));
                    }
                    Some(_) => {}
                }
            }
            _ => findings.push(ForecastFinding::new(
                code, ForecastReviewStatus::NotRun, Some(period),
                format!("the cash roll-forward cannot be checked in {period}: opening cash, closing cash or the month's change is not a finite number"),
            )),
        }
        previous = observed;
    }
}

fn missing_roll_forward(findings: &mut Vec<ForecastFinding>) {
    findings.push(ForecastFinding::new(
        "FR-CASH-ROLLFORWARD", ForecastReviewStatus::NotRun, None,
        "the cash roll-forward needs an ordered monthly index and one column each for ending_cash and change_in_cash".into(),
    ));
}

fn dollars(amount: f64) -> String {
    let fixed = format!("{:.2}", amount.abs());
    let (integer, fraction) = fixed.split_once('.').expect("two decimal places");
    let mut result = String::with_capacity(fixed.len() + integer.len() / 3 + 1);
    if amount.is_sign_negative() {
        result.push('-');
    }
    crate::reporting::grouped_digits(&mut result, integer);
    result.push('.');
    result.push_str(fraction);
    result
}
