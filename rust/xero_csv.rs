//! Delimited text for Xero exports and workspace table profiles.
//!
//! Adapted from the reader in accounting-review-pipeline's
//! xero-trial-balance-export, with strict quote checks and line numbers.

use std::{
    borrow::Cow,
    io,
    path::{Path, PathBuf},
};

pub(crate) use crate::python_text::quote as quoted;

use crate::{inputs::space, python_text::numeric_text};

const FIELD_LIMIT: usize = 131_072;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    StartRecord,
    StartField,
    InField,
    InQuotedField,
    AfterQuote,
    EatCrnl,
}

#[derive(Debug)]
pub(crate) struct Row<T = String> {
    pub line: usize,
    pub cells: Vec<T>,
}

pub(crate) fn find_columns<const N: usize>(
    header: &[String],
    fields: [&str; N],
    name: &str,
) -> Result<[usize; N], String> {
    let mut columns = [0; N];
    for (index, field) in fields.iter().enumerate() {
        let mut matches = header
            .iter()
            .enumerate()
            .filter(|(_, value)| value.trim_matches(space) == *field);
        columns[index] = matches
            .next()
            .ok_or_else(|| format!("{name} needs a {field} column"))?
            .0;
        if matches.next().is_some() {
            return Err(format!("{name} has multiple {field} columns"));
        }
    }
    Ok(columns)
}

pub(crate) fn parse(path: &Path, text: &str, strict: bool) -> Result<Vec<Row>, String> {
    records(path, text, strict).collect()
}

pub(crate) fn records<'a>(
    path: &'a Path,
    text: &'a str,
    strict: bool,
) -> impl Iterator<Item = Result<Row, String>> + 'a {
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    Reader::new(text, strict)
        .map(move |result| result.map_err(|(line, reason)| format!("{name} line {line}: {reason}")))
}

/// Borrow fields from ordinary lines. Quoted records use the same state
/// machine as Xero inputs so multiline fields and escaped quotes stay intact.
pub(crate) fn table_rows(
    text: &str,
    delimiter: char,
) -> impl Iterator<Item = Result<Row<Cow<'_, str>>, String>> {
    let mut reader = Reader::new(text, false);
    reader.table_delimiter = Some(delimiter);
    std::iter::from_fn(move || {
        loop {
            let line = reader.next_line()?;
            let content = line.trim_end_matches(['\r', '\n']);
            if content
                .chars()
                .all(|ch| matches!(ch, ' ' | '\t') && ch != delimiter)
            {
                continue;
            }
            if !content.contains('"') {
                return Some(Ok(Row {
                    line: reader.line,
                    cells: content.split(delimiter).map(Cow::Borrowed).collect(),
                }));
            }
            return Some(reader.read_row(line).map(|row| Row {
            line: row.line,
            cells: row.cells.into_iter().map(Cow::Owned).collect(),
        }).map_err(|(line, _)| {
            format!("Error tokenizing data. C error: EOF inside string starting at row {line}")
        }));
        }
    })
}

pub(crate) fn file_error(path: &Path, error: io::Error) -> String {
    let code = match error.kind() {
        io::ErrorKind::NotFound => "[Errno 2] No such file or directory",
        io::ErrorKind::AlreadyExists => "[Errno 17] File exists",
        _ => return format!("{}: {error}", path.display()),
    };
    let spelling: PathBuf = path.components().collect();
    format!("{code}: {}", quoted(&spelling.to_string_lossy()))
}

pub(crate) fn amount(raw: &str) -> Option<f64> {
    with_amount(raw, |value, _, _| value)
}

/// Give a control access to the original digits before binary rounding.
pub(crate) fn with_amount<T>(raw: &str, read: impl FnOnce(f64, &str, bool) -> T) -> Option<T> {
    let text = raw.trim_matches(space);
    let clean = if text.contains(['$', ',']) {
        Cow::Owned(text.replace(['$', ','], ""))
    } else {
        Cow::Borrowed(text)
    };
    if clean.is_empty() || clean == "-" {
        return Some(read(0.0, "0", false));
    }
    let enclosed = clean
        .strip_prefix('(')
        .and_then(|text| text.strip_suffix(')'));
    let text = enclosed.unwrap_or(&clean);
    let text = numeric_text(text)?;
    let value = text.parse::<f64>().ok()?;
    let negative = enclosed.is_some();
    value
        .is_finite()
        .then(|| read(if negative { -value } else { value }, &text, negative))
}

pub(crate) fn quoted_list<'a>(texts: impl IntoIterator<Item = &'a str>) -> String {
    format!(
        "[{}]",
        texts.into_iter().map(quoted).collect::<Vec<_>>().join(", ")
    )
}

struct Reader<'a> {
    rest: &'a str,
    line: usize,
    strict: bool,
    table_delimiter: Option<char>,
}

impl<'a> Reader<'a> {
    fn new(text: &'a str, strict: bool) -> Self {
        Self {
            rest: text.strip_prefix('\u{feff}').unwrap_or(text),
            line: 0,
            strict,
            table_delimiter: None,
        }
    }

    fn next_line(&mut self) -> Option<&'a str> {
        if self.rest.is_empty() {
            return None;
        }
        let end = self.rest.find(['\r', '\n']).map_or(self.rest.len(), |at| {
            at + if self.rest[at..].starts_with("\r\n") {
                2
            } else {
                1
            }
        });
        let (line, rest) = self.rest.split_at(end);
        self.rest = rest;
        self.line += 1;
        Some(line)
    }

    fn read_row(&mut self, mut line: &'a str) -> Result<Row, (usize, &'static str)> {
        let mut record = Record {
            cells: Vec::new(),
            field: String::new(),
            field_len: 0,
            state: State::StartRecord,
            delimiter: self.table_delimiter.unwrap_or(','),
            field_limit: self.table_delimiter.map_or(FIELD_LIMIT, |_| usize::MAX),
        };
        let first_line = self.line;
        loop {
            for ch in line.chars().map(Some).chain(std::iter::once(None)) {
                if let Err(reason) = record.step(ch, self.strict) {
                    self.rest = "";
                    return Err((self.line, reason));
                }
            }
            if record.state == State::StartRecord {
                break;
            }
            let Some(next) = self.next_line() else {
                if self.table_delimiter.is_some() {
                    return Err((first_line - 1, "unexpected end of data"));
                }
                if self.strict {
                    return Err((self.line, "unexpected end of data"));
                }
                record.save_field();
                break;
            };
            line = next;
        }
        Ok(Row {
            line: self.line,
            cells: record.cells,
        })
    }
}

impl Iterator for Reader<'_> {
    type Item = Result<Row, (usize, &'static str)>;

    fn next(&mut self) -> Option<Self::Item> {
        let first = self.next_line()?;
        Some(self.read_row(first))
    }
}

struct Record {
    cells: Vec<String>,
    field: String,
    field_len: usize,
    state: State,
    delimiter: char,
    field_limit: usize,
}

impl Record {
    fn save_field(&mut self) {
        self.cells.push(std::mem::take(&mut self.field));
        self.field_len = 0;
    }

    fn add_char(&mut self, ch: char) -> Result<(), &'static str> {
        if self.field_len == self.field_limit {
            return Err("field larger than field limit (131072)");
        }
        self.field.push(ch);
        self.field_len += 1;
        Ok(())
    }

    fn end_line(&mut self, ch: Option<char>) {
        self.save_field();
        self.state = if ch.is_none() {
            State::StartRecord
        } else {
            State::EatCrnl
        };
    }

    fn step(&mut self, ch: Option<char>, strict: bool) -> Result<(), &'static str> {
        match self.state {
            State::StartRecord => match ch {
                Some(ch) if !matches!(ch, '\n' | '\r') => {
                    self.state = State::StartField;
                    self.unquoted(Some(ch))
                }
                _ => {
                    self.state = State::EatCrnl;
                    Ok(())
                }
            },
            State::StartField | State::InField => self.unquoted(ch),
            State::InQuotedField => match ch {
                None => Ok(()),
                Some('"') => {
                    self.state = State::AfterQuote;
                    Ok(())
                }
                Some(ch) => self.add_char(ch),
            },
            State::AfterQuote => self.after_quote(ch, strict),
            State::EatCrnl => match ch {
                Some('\r' | '\n') => Ok(()),
                _ => {
                    self.state = State::StartRecord;
                    Ok(())
                }
            },
        }
    }

    fn unquoted(&mut self, ch: Option<char>) -> Result<(), &'static str> {
        match ch {
            None | Some('\r' | '\n') => self.end_line(ch),
            Some('"') if self.state == State::StartField => self.state = State::InQuotedField,
            Some(ch) if ch == self.delimiter => {
                self.save_field();
                self.state = State::StartField;
            }
            Some(ch) => {
                self.state = State::InField;
                return self.add_char(ch);
            }
        }
        Ok(())
    }

    fn after_quote(&mut self, ch: Option<char>, strict: bool) -> Result<(), &'static str> {
        match ch {
            Some('"') => {
                self.state = State::InQuotedField;
                self.add_char('"')
            }
            Some(ch) if ch == self.delimiter => self.unquoted(Some(ch)),
            None | Some('\r' | '\n') => self.unquoted(ch),
            Some(_) if strict => Err("',' expected after '\"'"),
            Some(ch) => {
                self.state = State::InField;
                self.add_char(ch)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_records_borrow_plain_fields_and_count_multiline_records_once() {
        let mut records = table_rows("\u{feff}a,b\r\n \t\r1,2\n\"x\"\"y\",\"a\nb\"\n3,4", ',');
        let header = records.next().unwrap().unwrap();
        assert!(matches!(header.cells[0], Cow::Borrowed("a")));
        assert_eq!(records.next().unwrap().unwrap().line, 3);
        let quoted = records.next().unwrap().unwrap();
        assert_eq!(quoted.line, 5);
        assert_eq!(quoted.cells, ["x\"y", "a\nb"]);
        assert_eq!(records.next().unwrap().unwrap().cells, ["3", "4"]);
        assert!(records.next().is_none());
    }

    #[test]
    fn field_limit_applies_to_exports_but_not_profiles() {
        let field = "é".repeat(FIELD_LIMIT + 1);
        let quoted = format!("\"{field}\"");
        for text in [&field, &quoted] {
            assert_eq!(
                Reader::new(text, true).next().unwrap().unwrap_err(),
                (1, "field larger than field limit (131072)")
            );
            assert_eq!(
                table_rows(text, ',').next().unwrap().unwrap().cells,
                [field.as_str()]
            );
        }
    }

    #[test]
    fn reports_physical_lines_and_preserves_csv_text() {
        let rows: Vec<_> = Reader::new("\u{feff}a,b\r\n\"x\"\"y\",\"s\rt\"\r\rone,\n", true)
            .collect::<Result<_, _>>()
            .unwrap();
        let observed: Vec<_> = rows
            .iter()
            .map(|row| (row.line, row.cells.as_slice()))
            .collect();
        assert_eq!(
            observed,
            [
                (1, &["a".into(), "b".into()][..]),
                (3, &["x\"y".into(), "s\rt".into()][..]),
                (4, &[][..]),
                (5, &["one".into(), "".into()][..])
            ]
        );
    }

    #[test]
    fn quote_recovery_applies_only_to_balance_exports() {
        assert_eq!(
            Reader::new("\"a\"b,c", false)
                .next()
                .unwrap()
                .unwrap()
                .cells,
            ["ab", "c"]
        );
        assert_eq!(
            Reader::new("\"a\"b,c", true).next().unwrap().unwrap_err(),
            (1, "',' expected after '\"'")
        );
        assert_eq!(
            Reader::new("\"a\nb\n", true).next().unwrap().unwrap_err(),
            (2, "unexpected end of data")
        );
        assert_eq!(
            Reader::new("a\"b,c", true).next().unwrap().unwrap().cells,
            ["a\"b", "c"]
        );
    }

    #[test]
    fn parses_signed_accounting_amounts_without_accepting_bad_numbers() {
        assert_eq!(amount(" ($1,234.50) "), Some(-1234.50));
        assert_eq!(amount("١_٢.٣"), Some(12.3));
        assert_eq!(amount("-"), Some(0.0));
        for invalid in ["9__0", "_10", "9e_2", "Inf", "(NaN)", "$ (5)"] {
            assert_eq!(amount(invalid), None, "{invalid}");
        }
    }
}
