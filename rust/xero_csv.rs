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

use crate::{
    inputs::space,
    role_payments::{decimal_digit, decimal_spelling},
};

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
pub(crate) struct Row {
    pub line: usize,
    pub cells: Vec<String>,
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

pub(crate) fn table_rows(text: &str, delimiter: char) -> Result<Vec<Row>, String> {
    let mut reader = Reader::new(text, false);
    reader.table_delimiter = Some(delimiter);
    reader
        .map(|result| {
            result.map_err(|(line, _)| {
                format!("Error tokenizing data. C error: EOF inside string starting at row {line}")
            })
        })
        .collect()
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
    let text = raw.trim_matches(space);
    let clean = if text.contains(['$', ',']) {
        Cow::Owned(text.replace(['$', ','], ""))
    } else {
        Cow::Borrowed(text)
    };
    if clean.is_empty() || clean == "-" {
        return Some(0.0);
    }
    let enclosed = clean
        .strip_prefix('(')
        .and_then(|text| text.strip_suffix(')'));
    let text = enclosed.unwrap_or(&clean);
    if text.contains('_') {
        let mut previous_digit = false;
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '_'
                && !(previous_digit
                    && chars
                        .peek()
                        .is_some_and(|&next| decimal_digit(next).is_ascii_digit()))
            {
                return None;
            }
            previous_digit = decimal_digit(ch).is_ascii_digit();
        }
    }
    let value: f64 = decimal_spelling(text).parse().ok()?;
    value
        .is_finite()
        .then_some(if enclosed.is_some() { -value } else { value })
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
}

impl Iterator for Reader<'_> {
    type Item = Result<Row, (usize, &'static str)>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut record = Record {
            cells: Vec::new(),
            field: String::new(),
            field_len: 0,
            state: State::StartRecord,
            delimiter: self.table_delimiter.unwrap_or(','),
            field_limit: self.table_delimiter.map_or(FIELD_LIMIT, |_| usize::MAX),
        };
        let mut first_line = None;
        while let Some(line) = self.next_line() {
            if let Some(separator) = self.table_delimiter
                && record.state == State::StartRecord
                && line
                    .chars()
                    .all(|ch| matches!(ch, ' ' | '\t' | '\r' | '\n') && ch != separator)
            {
                continue;
            }
            first_line.get_or_insert(self.line);
            for ch in line.chars().map(Some).chain(std::iter::once(None)) {
                if let Err(reason) = record.step(ch, self.strict) {
                    self.rest = "";
                    return Some(Err((self.line, reason)));
                }
            }
            if record.state == State::StartRecord {
                return Some(Ok(Row {
                    line: self.line,
                    cells: record.cells,
                }));
            }
        }
        if record.state == State::InQuotedField {
            if self.table_delimiter.is_some() {
                return Some(Err((first_line.unwrap_or(1) - 1, "unexpected end of data")));
            }
            if self.strict {
                return Some(Err((self.line, "unexpected end of data")));
            }
            record.save_field();
            return Some(Ok(Row {
                line: self.line,
                cells: record.cells,
            }));
        }
        None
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
        if self.state == State::StartRecord {
            match ch {
                None => return Ok(()),
                Some('\n' | '\r') => {
                    self.state = State::EatCrnl;
                    return Ok(());
                }
                Some(_) => self.state = State::StartField,
            }
        }
        match self.state {
            State::StartRecord => unreachable!("handled before reading a field"),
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
                None => {
                    self.state = State::StartRecord;
                    Ok(())
                }
                Some(_) => unreachable!("the reader supplies one physical line at a time"),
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
