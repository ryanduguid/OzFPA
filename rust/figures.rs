//! Match each figure in a written report to a source value.

use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::value::RawValue;

use crate::depreciation_amount::Decimal;
use crate::depreciation_json as json;
use crate::python_text::decimal_digit;

static FIGURES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d(?:[\d,.]*\d)?").expect("valid figure regex"));

static WORD_BOUNDARY_DIFFERENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\w~~[\p{L}\p{N}_]]").expect("valid word class difference"));

/// A pattern that should match one statement, with one source per capture group.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FigureTie<'a> {
    pub name: String,
    pub pattern: String,
    #[serde(borrow)]
    pub sources: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    text: String,
    #[serde(borrow)]
    ties: Vec<FigureTie<'a>>,
}

fn compile(pattern: &str, text: &str) -> Result<Regex, String> {
    let mut native = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            native.push(ch);
            continue;
        }
        match chars.next() {
            Some('w') => native.push_str(r"[\p{L}\p{N}_]"),
            Some('W') => native.push_str(r"[^\p{L}\p{N}_]"),
            Some('s') => native.push_str(r"[\s\x1c-\x1f]"),
            Some('S') => native.push_str(r"[^\s\x1c-\x1f]"),
            Some('b' | 'B') if WORD_BOUNDARY_DIFFERENCE.is_match(text) => {
                return Err("word boundary is ambiguous for the supplied text".into());
            }
            next => {
                native.push('\\');
                native.extend(next);
            }
        }
    }
    RegexBuilder::new(&native)
        .multi_line(true)
        .build()
        .map_err(|error| error.to_string())
}

fn currency_cents(found: &str) -> Option<i128> {
    let amount: String = found
        .chars()
        .map(decimal_digit)
        .filter(|ch| ch.is_ascii_digit() || *ch == '.')
        .collect();
    let cents = Decimal::parse(&amount).ok()?.rounded_cents_half_up()?;
    Some(if found.starts_with('(') || found.contains('-') {
        -cents
    } else {
        cents
    })
}

fn same(found: &str, source: &RawValue) -> bool {
    if let Some(text) = json::string(Some(source)) {
        return found == text;
    }
    let expected = json::describe(Some(source), false);
    let Ok(expected) = Decimal::parse(&expected) else {
        return false;
    };
    if found.contains('$') {
        return currency_cents(found)
            .zip(expected.rounded_cents_half_up())
            .is_some_and(|(actual, target)| actual == target);
    }
    Decimal::parse(&found.replace(',', "")).is_ok_and(|actual| actual.same_value(&expected))
}

fn find_unique_match<'a>(
    regex: &regex::Regex,
    text: &'a str,
    name: &str,
) -> Result<Result<regex::Match<'a>, usize>, String> {
    let mut first = None;
    let mut offset = 0;
    let mut count = 0;
    // find_iter skips empty matches immediately after a non-empty match.
    while let Some(found) = regex.find_at(text, offset) {
        if found.is_empty() {
            return Err(format!("{name}: pattern matched an empty span"));
        }
        first.get_or_insert(found);
        offset = found.end();
        count += 1;
    }
    Ok(first.filter(|_| count == 1).ok_or(count))
}

fn check_tie(
    text: &str,
    tie: &FigureTie<'_>,
    problems: &mut Vec<String>,
    covered: &mut Vec<(usize, usize)>,
) -> Result<(), String> {
    let regex = compile(&tie.pattern, text)
        .map_err(|error| format!("{}: invalid pattern: {error}", tie.name))?;
    let first = match find_unique_match(&regex, text, &tie.name)? {
        Ok(found) => found,
        Err(count) => {
            problems.push(format!("{}: pattern matched {count} times", tie.name));
            return Ok(());
        }
    };
    let captures = regex
        .captures_at(text, first.start())
        .expect("the pattern already matched at this offset");
    covered.extend(
        captures
            .iter()
            .skip(1)
            .flatten()
            .map(|m| (m.start(), m.end())),
    );
    let count = captures.len() - 1;
    if count != tie.sources.len() {
        problems.push(format!(
            "{}: {count} figures, {} sources",
            tie.name,
            tie.sources.len()
        ));
        return Ok(());
    }
    for (found, source) in captures.iter().skip(1).zip(&tie.sources) {
        if !found.is_some_and(|m| same(m.as_str(), source)) {
            let displayed = found.map_or("None", |m| m.as_str());
            let expected = json::describe(Some(source), false);
            problems.push(format!("{}: text {displayed}, source {expected}", tie.name));
        }
    }
    Ok(())
}

/// Compare statements to their source values and report each untied numeric token.
///
/// Patterns use multiline Rust regex syntax. A full match must span text.
pub fn figure_problems(text: &str, ties: &[FigureTie<'_>]) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    let mut covered = Vec::new();
    for tie in ties {
        check_tie(text, tie, &mut problems, &mut covered)?;
    }

    covered.sort_unstable();
    let mut groups = covered.into_iter().peekable();
    let mut last_end = 0;
    let mut previous = 0;
    let mut line = 1;
    for figure in FIGURES.find_iter(text) {
        // A single group must contain the full token. Adjacent groups cannot
        // jointly cover it, even if they leave no gap.
        while let Some((_, end)) = groups.next_if(|&(start, _)| start <= figure.start()) {
            last_end = last_end.max(end);
        }
        line += text[previous..figure.start()]
            .bytes()
            .filter(|&b| b == b'\n')
            .count();
        previous = figure.start();
        if figure.end() > last_end {
            problems.push(format!(
                "untied figure '{}' on line {line}",
                figure.as_str()
            ));
        }
    }
    Ok(problems)
}

/// Check a JSON object containing report text and an ordered array of ties.
pub fn figure_ties(config: &str) -> Result<Vec<String>, String> {
    let request: Request<'_> = serde_json::from_str(config).map_err(|error| error.to_string())?;
    figure_problems(&request.text, &request.ties)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_needs_one_covering_capture() {
        let config = r#"{
            "text":"Note 1234\nAnd 56",
            "ties":[{"name":"Split","pattern":"(12)(34)","sources":[12,34]},
                    {"name":"Whole","pattern":"((5)6)","sources":[56,5]}]
        }"#;
        assert_eq!(
            figure_ties(config).unwrap(),
            ["untied figure '1234' on line 1"]
        );
    }

    #[test]
    fn rounds_currency_in_decimal_context_before_rounding_half_up() {
        let config = r#"{
            "text":"Fee $1.00499999999999999999999999999\nCash $12345678901234567890123456.005",
            "ties":[{"name":"Fee","pattern":"^Fee (.*)$","sources":[1.005]},
                    {"name":"Cash","pattern":"^Cash (.*)$","sources":[12345678901234567890123456]}]
        }"#;
        assert!(figure_ties(config).unwrap().is_empty());
    }

    #[test]
    fn uses_letter_and_number_word_classes() {
        let config = r#"{
            "text":"e\u0301: 7",
            "ties":[{"name":"Count","pattern":"\\w: ([0-9])","sources":[7]}]
        }"#;
        assert_eq!(
            figure_ties(config).unwrap(),
            [
                "Count: pattern matched 0 times",
                "untied figure '7' on line 1",
            ]
        );
        let ambiguous = config.replace(r"\\w", r"\\b");
        assert!(
            figure_ties(&ambiguous)
                .unwrap_err()
                .contains("word boundary")
        );
    }

    #[test]
    fn refuses_an_empty_statement_match() {
        let config = r#"{
            "text":"1",
            "ties":[{"name":"Statement","pattern":"((?:)|\\d)","sources":[""]}]
        }"#;
        assert!(figure_ties(config).unwrap_err().contains("empty span"));
        let trailing = config
            .replace(r"((?:)|\\d)", r"(\\d+)|$")
            .replace(r#"[""]"#, "[1]");
        assert!(figure_ties(&trailing).unwrap_err().contains("empty span"));
    }
}
