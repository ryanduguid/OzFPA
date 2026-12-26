//! Budgets from two saved Xero Accounting API response files.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fmt, fs,
    path::Path,
    sync::LazyLock,
};

use regex::Regex;
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;

use crate::{
    XeroReport, XeroRow,
    depreciation_json::{Object, describe, kind, legacy_constants, raw, string, truthy},
    inputs::space,
    xero_csv::{file_error, quoted, quoted_list},
};

static PERIOD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[0-9]{4}-(?:0[1-9]|1[0-2])\z").expect("Xero budget month expression")
});
static PLAIN_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A-?[0-9]+(?:\.[0-9]+)?\z").expect("Xero budget amount expression")
});

/// A saved Xero budget with one posting report per month.
#[derive(Debug)]
pub struct XeroBudget {
    pub budget_id: String,
    pub description: String,
    pub budget_type: String,
    pub periods: Vec<String>,
    pub reports: BTreeMap<String, XeroReport>,
}

impl XeroBudget {
    /// Compare monthly revenue with the caller's GST-exclusive controls.
    ///
    /// # Errors
    ///
    /// Returns an error for controls outside the budget or a mixed basis.
    pub fn gst_inclusive(&self, controls: &BTreeMap<String, f64>) -> Result<Option<bool>, String> {
        let unknown: Vec<_> = controls
            .keys()
            .filter(|period| !self.reports.contains_key(*period))
            .map(String::as_str)
            .collect();
        if !unknown.is_empty() {
            return Err(format!(
                "controls name months outside the budget: {}",
                quoted_list(unknown)
            ));
        }
        let results: Vec<_> = controls
            .iter()
            .map(|(period, amount)| (period, self.reports[period].gst_inclusive(Some(*amount))))
            .collect();
        let inclusive = results.iter().any(|(_, basis)| *basis == Some(true));
        let exclusive = results.iter().any(|(_, basis)| *basis == Some(false));
        if inclusive && exclusive {
            let details = results
                .iter()
                .map(|(period, basis)| {
                    let basis = match basis {
                        Some(true) => "True",
                        Some(false) => "False",
                        None => "None",
                    };
                    format!("{}: {basis}", quoted(period))
                })
                .collect::<Vec<_>>();
            return Err(format!(
                "mixed GST basis across budget months: {{{}}}",
                details.join(", ")
            ));
        }
        if inclusive {
            return Ok(Some(true));
        }
        Ok((results.len() == self.periods.len()
            && exclusive
            && results.iter().all(|(_, basis)| *basis == Some(false)))
        .then_some(false))
    }
}

struct SavedObject<'a> {
    fields: Object<'a>,
    repeated: BTreeSet<String>,
}

impl<'de> Deserialize<'de> for SavedObject<'de> {
    fn deserialize<D: Deserializer<'de>>(source: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;
        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = SavedObject<'de>;

            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut fields = Object::new();
                let mut repeated = BTreeSet::new();
                while let Some((key, value)) = map.next_entry::<String, &RawValue>()? {
                    if fields.contains_key(&key) {
                        repeated.insert(key.clone());
                    }
                    fields.insert(key, value);
                }
                Ok(SavedObject { fields, repeated })
            }
        }
        source.deserialize_map(ObjectVisitor)
    }
}

struct Scanner<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn skip_ws(&mut self) -> usize {
        let bytes = self.text.as_bytes();
        while let Some(b' ' | b'\t' | b'\r' | b'\n') = bytes.get(self.pos) {
            self.pos += 1;
        }
        self.pos
    }

    fn scan_raw_string(&mut self) -> (usize, usize, bool) {
        let bytes = self.text.as_bytes();
        let start = self.pos;
        self.pos += 1;
        let mut escaped = false;
        loop {
            match bytes[self.pos] {
                b'\\' => {
                    escaped = true;
                    self.pos += 2;
                }
                b'"' => {
                    let end = self.pos;
                    self.pos += 1;
                    return (start, end, escaped);
                }
                _ => self.pos += 1,
            }
        }
    }

    fn scan_key(&mut self) -> Cow<'a, str> {
        let (start, end, escaped) = self.scan_raw_string();
        if escaped {
            Cow::Owned(
                serde_json::from_str::<String>(&self.text[start..=end])
                    .expect("validated JSON string"),
            )
        } else {
            Cow::Borrowed(&self.text[start + 1..end])
        }
    }

    fn skip_primitive(&mut self) {
        let bytes = self.text.as_bytes();
        while let Some(byte) = bytes.get(self.pos) {
            if matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | b',' | b']' | b'}') {
                break;
            }
            self.pos += 1;
        }
    }

    fn scan_object(
        &mut self,
        depth: usize,
        target: Option<&str>,
    ) -> Result<Option<&'a str>, String> {
        self.pos += 1;
        self.skip_ws();
        if self.text.as_bytes()[self.pos] == b'}' {
            self.pos += 1;
            return Ok(None);
        }
        let mut seen = HashSet::new();
        let mut repeated = BTreeSet::new();
        let mut found = None;
        loop {
            self.skip_ws();
            let key = self.scan_key();
            self.skip_ws();
            self.pos += 1;
            let val_start = self.skip_ws();
            self.scan_value(depth + 1, None)?;
            let val_end = self.pos;
            if target == Some(key.as_ref()) {
                found = Some(&self.text[val_start..val_end]);
            }
            if seen.contains(&key) {
                repeated.insert(key);
            } else {
                seen.insert(key);
            }
            self.skip_ws();
            let more = self.text.as_bytes()[self.pos] == b',';
            self.pos += 1;
            if !more {
                break;
            }
        }
        if !repeated.is_empty() {
            return Err(format!(
                "JSON object repeats {}",
                quoted_list(repeated.iter().map(|key| key.as_ref())),
            ));
        }
        Ok(found)
    }

    fn scan_array(&mut self, depth: usize) -> Result<(), String> {
        self.pos += 1;
        self.skip_ws();
        if self.text.as_bytes()[self.pos] == b']' {
            self.pos += 1;
            return Ok(());
        }
        loop {
            self.scan_value(depth + 1, None)?;
            self.skip_ws();
            let more = self.text.as_bytes()[self.pos] == b',';
            self.pos += 1;
            if !more {
                break;
            }
        }
        Ok(())
    }

    fn scan_value(
        &mut self,
        depth: usize,
        target: Option<&str>,
    ) -> Result<Option<&'a str>, String> {
        if depth == 128 {
            return Err("Xero response JSON is nested more than 128 levels".into());
        }
        self.skip_ws();
        match self.text.as_bytes()[self.pos] {
            b'{' => self.scan_object(depth, target),
            b'[' => {
                self.scan_array(depth)?;
                Ok(None)
            }
            b'"' => {
                self.scan_raw_string();
                Ok(None)
            }
            _ => {
                self.skip_primitive();
                Ok(None)
            }
        }
    }
}

fn json_error(error: serde_json::Error) -> String {
    format!("invalid Xero response JSON: {error}")
}

fn response<'a>(source: &'a str, key: &str, path: &Path) -> Result<&'a RawValue, String> {
    let payload: &RawValue =
        serde_json::from_str(source.strip_prefix('\u{feff}').unwrap_or(source))
            .map_err(json_error)?;
    let mut scanner = Scanner {
        text: payload.get(),
        pos: 0,
    };
    scanner
        .scan_value(0, Some(key))?
        .map(|slice| serde_json::from_str(slice).expect("validated JSON value"))
        .ok_or_else(|| {
            format!(
                "expected a Xero API response holding {} in {}",
                quoted(key),
                path.display(),
            )
        })
}

fn objects<'a>(value: Option<&'a RawValue>, name: &str) -> Result<Vec<Object<'a>>, String> {
    let value = raw(value);
    if value == "null" {
        return Ok(Vec::new());
    }
    serde_json::from_str(value).map_err(|_| format!("expected {name} to be a list of objects"))
}

fn saved_budget(value: &RawValue) -> Result<Object<'_>, String> {
    let value = if kind(Some(value)) == "list" {
        match serde_json::from_str::<Vec<&RawValue>>(value.get())
            .map_err(json_error)?
            .as_slice()
        {
            [single] => *single,
            _ => value,
        }
    } else {
        value
    };
    serde_json::from_str::<Object<'_>>(value.get()).map_err(|_| {
        "expected a single budget; budget lines come back only from GET /Budgets/{BudgetID}".into()
    })
}

fn field<'a>(record: &Object<'a>, key: &str) -> Option<&'a RawValue> {
    record.get(key).copied()
}

fn text(value: Option<&RawValue>) -> Option<String> {
    string(value).filter(|value| !value.trim_matches(space).is_empty())
}

fn tracking_label(budget: &Object<'_>, budget_type: &str) -> Result<String, String> {
    let mut labels = Vec::new();
    for item in objects(field(budget, "Tracking"), "Tracking")? {
        let (Some(name), Some(option)) = (text(field(&item, "Name")), text(field(&item, "Option")))
        else {
            return Err("budget tracking needs a category name and option for each entry".into());
        };
        labels.push(format!("{name}: {option}"));
    }
    if (budget_type == "TRACKING") == labels.is_empty() {
        return Err(
            "a TRACKING budget needs tracking options and an OVERALL budget has none".into(),
        );
    }
    Ok(labels.join("; "))
}

fn chart(value: &RawValue) -> Result<HashMap<String, Object<'_>>, String> {
    let mut result = HashMap::new();
    for account in objects(Some(value), "Accounts")? {
        let id = string(field(&account, "AccountID")).ok_or_else(|| {
            format!(
                "chart account without an AccountID: {}",
                describe(field(&account, "Name"), true),
            )
        })?;
        if result.contains_key(&id) {
            return Err(format!("chart lists account {id} more than once"));
        }
        result.insert(id, account);
    }
    Ok(result)
}

struct BudgetAccount {
    id: String,
    code: String,
    name: String,
    sign: f64,
}

fn account_sign(account_type: Option<&RawValue>, name: &str) -> Result<f64, String> {
    match string(account_type).as_deref() {
        Some("REVENUE" | "SALES" | "OTHERINCOME") => Ok(1.0),
        Some("EXPENSE" | "DIRECTCOSTS" | "OVERHEADS" | "DEPRECIATN") => Ok(-1.0),
        Some(
            kind @ ("BANK" | "CURRENT" | "CURRLIAB" | "EQUITY" | "FIXED" | "INVENTORY"
            | "LIABILITY" | "NONCURRENT" | "PREPAYMENT" | "TERMLIAB"),
        ) => Err(format!(
            "budget line on balance-sheet account {} ({kind}); this reader takes profit and loss budgets only",
            quoted(name),
        )),
        _ => Err(format!(
            "unknown account type {} for {}",
            describe(account_type, true),
            quoted(name)
        )),
    }
}

fn account(
    line: &Object<'_>,
    chart: &HashMap<String, Object<'_>>,
) -> Result<BudgetAccount, String> {
    let id_value = field(line, "AccountID");
    let unknown = || {
        format!(
            "budget account {} is not in the chart of accounts",
            describe(id_value, true)
        )
    };
    let id = string(id_value).ok_or_else(unknown)?;
    let account = chart.get(&id).ok_or_else(unknown)?;
    let code_value = field(account, "Code").filter(|value| truthy(Some(value)));
    let code = code_value.map_or_else(
        || Ok(String::new()),
        |value| string(Some(value)).ok_or_else(|| format!("chart account {id} code must be text")),
    )?;
    if let Some(declared) = field(line, "AccountCode")
        && string(Some(declared)).as_deref() != Some(&code)
    {
        return Err(format!(
            "budget code {} differs from the chart's {}",
            describe(Some(declared), true),
            quoted(&code),
        ));
    }
    let name =
        text(field(account, "Name")).ok_or_else(|| format!("chart account {id} has no name"))?;
    let sign = account_sign(field(account, "Type"), &name)?;
    Ok(BudgetAccount {
        id,
        code,
        name,
        sign,
    })
}

fn amount(balance: &Object<'_>) -> Result<f64, String> {
    if balance.contains_key("UnitAmount") {
        return Err("budget balance carries UnitAmount as well as Amount; Xero's documentation does not settle which is the budgeted amount".into());
    }
    let value = field(balance, "Amount");
    let invalid = || {
        format!(
            "budget amount {} is not a plain finite number",
            describe(value, true)
        )
    };
    let numeric = match kind(value) {
        "str" => {
            let text = string(value).ok_or_else(invalid)?;
            if !PLAIN_NUMBER.is_match(&text) {
                return Err(invalid());
            }
            text.parse::<f64>()
        }
        "int" if raw(value) == "-0" => return Ok(0.0),
        "int" | "float" => raw(value).parse::<f64>(),
        _ => return Err(invalid()),
    };
    numeric
        .ok()
        .filter(|amount| amount.is_finite())
        .ok_or_else(invalid)
}

fn balances(line: &Object<'_>, name: &str) -> Result<BTreeMap<String, f64>, String> {
    let mut values = BTreeMap::new();
    for balance in objects(field(line, "BudgetBalances"), "BudgetBalances")? {
        let period = field(&balance, "Period");
        let month = string(period)
            .filter(|value| PERIOD.is_match(value))
            .ok_or_else(|| format!("budget period {} is not YYYY-MM", describe(period, true)))?;
        if values.contains_key(&month) {
            return Err(format!(
                "budget line for {} repeats period {month}",
                quoted(name)
            ));
        }
        values.insert(month, amount(&balance)?);
    }
    if values.is_empty() {
        return Err(format!(
            "budget line for {} has missing periods: none given",
            quoted(name)
        ));
    }
    Ok(values)
}

fn month_number(period: &str) -> usize {
    let year = period[..4].parse::<usize>().expect("validated year");
    let month = period[5..].parse::<usize>().expect("validated month");
    year * 12 + month
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| file_error(path, error))
}

/// Read a JSON object of monthly GST-exclusive budget controls.
///
/// # Errors
///
/// Returns an error for ambiguous keys or invalid or unreadable controls.
pub fn read_xero_budget_controls(path: &Path) -> Result<BTreeMap<String, f64>, String> {
    let contents = read(path)?;
    let source = contents.strip_prefix('\u{feff}').unwrap_or(&contents);
    let controls: SavedObject<'_> = serde_json::from_str(source).map_err(json_error)?;
    if !controls.repeated.is_empty() {
        return Err(format!(
            "JSON object repeats {}",
            quoted_list(controls.repeated.iter().map(String::as_str)),
        ));
    }
    controls
        .fields
        .into_iter()
        .map(|(month, value)| {
            let amount = value
                .get()
                .parse::<f64>()
                .ok()
                .filter(|amount| amount.is_finite())
                .ok_or_else(|| {
                    format!(
                        "budget control for {} must be a finite number",
                        quoted(&month)
                    )
                })?;
            Ok((month, amount))
        })
        .collect()
}

fn collect_budget_reports(
    lines: Vec<Object<'_>>,
    chart: &HashMap<String, Object<'_>>,
    tracking: &str,
) -> Result<BTreeMap<String, XeroReport>, String> {
    let mut reports = BTreeMap::<String, XeroReport>::new();
    let mut names = HashMap::<String, String>::new();
    let mut ids = HashSet::new();
    let mut expected = BTreeSet::new();
    for line in lines {
        let entry = account(&line, chart)?;
        if !ids.insert(entry.id.clone()) {
            return Err(format!("budget lists account {} more than once", entry.id));
        }
        if let Some(previous) = names.insert(entry.name.clone(), entry.id.clone()) {
            return Err(format!(
                "accounts {previous} and {} share the name {}",
                entry.id,
                quoted(&entry.name),
            ));
        }
        let balances = balances(&line, &entry.name)?;
        let periods: BTreeSet<_> = balances.keys().cloned().collect();
        if expected.is_empty() {
            expected = periods;
        } else if expected != periods {
            return Err(format!(
                "budget line for {} has missing periods: {}",
                quoted(&entry.name),
                quoted_list(expected.symmetric_difference(&periods).map(String::as_str)),
            ));
        }
        for (period, amount) in balances {
            reports.entry(period).or_default().rows.push(XeroRow {
                code: entry.code.clone(),
                account: entry.name.clone(),
                amount: entry.sign * amount,
                tracking_option: tracking.to_string(),
            });
        }
    }
    Ok(reports)
}

/// Read a saved single-budget response and chart of accounts into monthly reports.
///
/// # Errors
///
/// Returns an error for unreadable or ambiguous responses, invalid accounts
/// or amounts and missing, inconsistent or repeated budget periods.
pub fn read_xero_budget(budget_path: &Path, accounts_path: &Path) -> Result<XeroBudget, String> {
    let budget_source = read(budget_path)?;
    let budget_wire = legacy_constants(&budget_source);
    let budget = saved_budget(response(&budget_wire, "Budgets", budget_path)?)?;
    let budget_id = field(&budget, "BudgetID");
    let budget_id = text(budget_id)
        .ok_or_else(|| format!("budget without a BudgetID: {}", describe(budget_id, true)))?;
    let budget_type = field(&budget, "Type");
    let budget_type = string(budget_type)
        .filter(|value| matches!(value.as_str(), "OVERALL" | "TRACKING"))
        .ok_or_else(|| format!("unknown budget type {}", describe(budget_type, true)))?;
    let tracking = tracking_label(&budget, &budget_type)?;

    let accounts_source = read(accounts_path)?;
    let accounts_wire = legacy_constants(&accounts_source);
    let chart = chart(response(&accounts_wire, "Accounts", accounts_path)?)?;
    let lines = objects(field(&budget, "BudgetLines"), "BudgetLines")?;
    if lines.is_empty() {
        return Err("no budget lines; request a single budget with GET /Budgets/{BudgetID}".into());
    }
    let reports = collect_budget_reports(lines, &chart, &tracking)?;
    let periods: Vec<_> = reports.keys().cloned().collect();
    let first = periods.first().expect("budget lines have balances");
    let last = periods.last().expect("budget lines have balances");
    if month_number(last) - month_number(first) + 1 != periods.len() {
        return Err(format!(
            "budget has missing periods between {first} and {last}"
        ));
    }
    let description = field(&budget, "Description");
    Ok(XeroBudget {
        budget_id,
        description: if truthy(description) {
            describe(description, false)
        } else {
            String::new()
        },
        budget_type,
        periods,
        reports,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_check(value: &RawValue, depth: usize) -> Result<(), String> {
        if depth == 128 {
            return Err("Xero response JSON is nested more than 128 levels".into());
        }
        match kind(Some(value)) {
            "dict" => {
                let saved: SavedObject<'_> =
                    serde_json::from_str(value.get()).map_err(json_error)?;
                for child in saved.fields.values() {
                    reference_check(child, depth + 1)?;
                }
                if !saved.repeated.is_empty() {
                    return Err(format!(
                        "JSON object repeats {}",
                        quoted_list(saved.repeated.iter().map(String::as_str)),
                    ));
                }
            }
            "list" => {
                let items: Vec<&RawValue> =
                    serde_json::from_str(value.get()).map_err(json_error)?;
                for child in items {
                    reference_check(child, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn reference_response<'a>(
        source: &'a str,
        key: &str,
        path: &Path,
    ) -> Result<&'a RawValue, String> {
        let payload: &RawValue =
            serde_json::from_str(source.strip_prefix('\u{feff}').unwrap_or(source))
                .map_err(json_error)?;
        reference_check(payload, 0)?;
        serde_json::from_str::<Object<'a>>(payload.get())
            .ok()
            .and_then(|fields| fields.get(key).copied())
            .ok_or_else(|| {
                format!(
                    "expected a Xero API response holding {} in {}",
                    quoted(key),
                    path.display(),
                )
            })
    }

    #[test]
    fn single_pass_scanner_matches_reference_on_depth_duplicates_and_escapes() {
        let path = Path::new("budget.json");
        let depth_127 = format!("{}0{}", "[".repeat(127), "]".repeat(127));
        let depth_128 = format!("{}0{}", "[".repeat(128), "]".repeat(128));
        let depth_129 = format!("{}{}", "[".repeat(129), "]".repeat(129));
        let cases = [
            "\u{feff}{ \t\r\n \"Budgets\": [], \"empty\": {}, \"note\": \"a\\\"b\\\\c\", \"n\": 1e9999 }",
            r#"{"\u0042udgets":{"x":1},"other":null}"#,
            r#"{"a":{"x":1,"x":2},"b":3,"b":4}"#,
            r#"{"z":1,"a":2,"z":3,"a":4,"Budgets":[]}"#,
            r#"{"Budgets":[[],[1,2,3],true,false,-0,12.5]}"#,
            r#"{"Other":1}"#,
            r#"{}"#,
            r#"[]"#,
            r#"42"#,
            r#""plain""#,
            r#"{"broken": "#,
            &depth_127,
            &depth_128,
            &depth_129,
        ];
        for source in cases {
            assert_eq!(
                response(source, "Budgets", path).map(RawValue::get),
                reference_response(source, "Budgets", path).map(RawValue::get),
                "mismatch for {source}"
            );
        }
    }
}
