//! Format saved workspace scalars using the Python writer's quoting and folding rules.

use yaml_serde::Value;

use crate::{cash13_exports::yaml_label, workspace_yaml::saved_record};

pub(crate) fn yaml_scalar(text: &str, column: usize, indent: &str) -> String {
    yaml_string(text, column, indent, true)
}

pub(crate) fn yaml_key(text: &str) -> String {
    yaml_string(text, 0, "", false)
}

fn yaml_string(text: &str, column: usize, indent: &str, wrap: bool) -> String {
    // The Python writer uses single quotes for printable strings that need
    // quoting and hexadecimal escapes for non-ASCII text.
    if text
        .bytes()
        .any(|byte| !matches!(byte, b' '..=b'~' | b'\n'))
        || text.contains(" \n")
        || text.contains("\n ")
    {
        return double_quoted_scalar(text, column, indent, wrap);
    }
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let legacy_integer = digits.starts_with(|c: char| c.is_ascii_digit())
        && digits.bytes().all(|c| c.is_ascii_digit() || c == b'_');
    let plain = !legacy_integer
        && !text.contains('\n')
        && !text.starts_with(['\'', '"'])
        && saved_record::<Value>(&format!("value: {text}"))
            .ok()
            .and_then(|record| {
                record
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .as_deref()
            == Some(text);
    fold_scalar(text, column, indent, !plain, wrap)
}

fn fold_scalar(text: &str, mut column: usize, indent: &str, quoted: bool, wrap: bool) -> String {
    let mut out = String::new();
    if quoted {
        out.push('\'');
        column += 1;
    }
    let mut chars = text.chars().peekable();
    let mut first = true;
    while let Some(ch) = chars.next() {
        match ch {
            '\n' => {
                // A quoted YAML line break folds to a space. The extra break
                // preserves every newline in the original run.
                out.push_str("\n\n");
                while chars.next_if_eq(&'\n').is_some() {
                    out.push('\n');
                }
                out.push_str(indent);
                column = indent.len();
            }
            ' ' => {
                let start = out.len();
                out.push(' ');
                while chars.next_if_eq(&' ').is_some() {
                    out.push(' ');
                }
                let spaces = out.len() - start;
                if wrap && !first && chars.peek().is_some() && spaces == 1 && column > 80 {
                    out.pop();
                    out.push('\n');
                    out.push_str(indent);
                    column = indent.len();
                } else {
                    column += spaces;
                }
            }
            ch => {
                out.push(ch);
                column += 1;
                if quoted && ch == '\'' {
                    out.push(ch);
                    column += 1;
                }
            }
        }
        first = false;
    }
    if quoted {
        out.push('\'');
    }
    out
}

fn double_quoted_scalar(text: &str, column: usize, indent: &str, wrap: bool) -> String {
    // Double-quoted continuations keep the newline out of the value and
    // escape any initial space after the continuation.
    let continuation = |out: &mut String, leading_space| {
        out.push_str("\\\n");
        out.push_str(indent);
        if leading_space {
            out.push('\\');
        }
        indent.len() + usize::from(leading_space)
    };
    let mut out = String::from("\"");
    let mut column = column + 1;
    let mut chars = text.chars().enumerate().peekable();
    let mut previous_escape = false;
    while let Some((index, ch)) = chars.next() {
        let interior = index != 0 && chars.peek().is_some();
        let escape = !matches!(ch, ' '..='~') || matches!(ch, '"' | '\\');
        if !escape {
            if wrap && interior && (ch == ' ' || previous_escape) && column > 80 {
                column = continuation(&mut out, ch == ' ');
            }
            out.push(ch);
            column += 1;
        } else {
            let start = out.len();
            push_escape(&mut out, ch);
            column += out.len() - start;
            if wrap && interior && column > 81 {
                column = continuation(&mut out, chars.peek().is_some_and(|&(_, ch)| ch == ' '));
            }
        }
        previous_escape = escape;
    }
    out.push('"');
    out
}

fn push_escape(out: &mut String, ch: char) {
    match ch {
        '\0' => out.push_str("\\0"),
        '\x07' => out.push_str("\\a"),
        '\x0b' => out.push_str("\\v"),
        '\x1b' => out.push_str("\\e"),
        ch => {
            let quoted = yaml_label(ch.encode_utf8(&mut [0; 4]));
            out.push_str(&quoted[1..quoted.len() - 1]);
        }
    }
}
