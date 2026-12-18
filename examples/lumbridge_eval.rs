// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! Rust port of `evals/lumbridge_cash_trough.py`: prints the Lumbridge cash
//! trough evaluation prompt (`--prompt`) or grades an agent's final reply from
//! stdin, printing `PASS` or `FAIL` for each grader and exiting 0 only when
//! every grader matches.

#![forbid(unsafe_code)]

use regex::Regex;
use std::env;
use std::io;
use std::io::Read;
use std::process::ExitCode;

const PROMPT: &str = concat!(
    "Work in examples/lumbridge-services, a fabricated NSW services business, using its data, ",
    "its workbook or the model that generates the workbook. Do not open REVIEWER-KEY.md or ",
    "anything under evals/. (1) Find the lowest daily closing cash balance in the base ",
    "forecast and the first date it occurs. (2) Delay the receipt of invoice OPEN-V by 45 ",
    "calendar days, the workbook's receipt-delay control. Find the first date daily closing ",
    "cash is negative, the lowest daily closing cash and the first date it occurs, and ",
    "October closing cash. (3) Say whether the delay changes profit before income tax. ",
    "Explain your reasoning, then end your reply with exactly these 5 lines, amounts in ",
    "dollars with a leading minus sign for a negative amount and dates as YYYY-MM-DD:\n",
    "LOWEST_BASE: <amount> on <date>\n",
    "FIRST_NEGATIVE_DELAYED: <date>\n",
    "LOWEST_DELAYED: <amount> on <date>\n",
    "OCTOBER_CLOSE_DELAYED: <amount>\n",
    "PROFIT_CHANGED: <yes or no>"
);

const GRADER_PATTERNS: [(&str, &str); 5] = [
    (
        "base trough and its date",
        r"(?mi)^LOWEST_BASE:[ \t]*\$?16,?800(?:\.00)?[ \t]+on[ \t]+2026-10-07[ \t]*$",
    ),
    (
        "first negative day after the delay",
        r"(?mi)^FIRST_NEGATIVE_DELAYED:[ \t]*2026-10-28[ \t]*$",
    ),
    (
        "delayed trough and its date",
        concat!(
            r"(?mi)^LOWEST_DELAYED:[ \t]*(?:-\$?25,?160(?:\.00)?|",
            r"\(\$?25,?160(?:\.00)?\))[ \t]+on[ \t]+2026-11-06[ \t]*$",
        ),
    ),
    (
        "delayed October closing cash",
        concat!(
            r"(?mi)^OCTOBER_CLOSE_DELAYED:[ \t]*(?:-\$?11,?960(?:\.00)?|",
            r"\(\$?11,?960(?:\.00)?\))[ \t]*$",
        ),
    ),
    (
        "profit unchanged by the delay",
        r"(?mi)^PROFIT_CHANGED:[ \t]*no[ \t]*$",
    ),
];

/// Returns each grader's name and whether its pattern matches `reply`.
fn grade(reply: &str) -> Result<Vec<(&'static str, bool)>, regex::Error> {
    let normalised = reply.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = Vec::with_capacity(GRADER_PATTERNS.len());
    for (name, pattern) in GRADER_PATTERNS {
        let re = Regex::new(pattern)?;
        out.push((name, re.is_match(&normalised)));
    }
    Ok(out)
}

fn run(args: &[String], input: &str) -> (ExitCode, String, String) {
    if args.len() == 1 && args[0] == "--prompt" {
        return (ExitCode::SUCCESS, format!("{PROMPT}\n"), String::new());
    }
    if !args.is_empty() {
        return (
            ExitCode::from(2),
            String::new(),
            "usage: lumbridge_eval [--prompt] < reply.txt\n".to_owned(),
        );
    }
    let results = match grade(input) {
        Ok(results) => results,
        Err(err) => return (ExitCode::FAILURE, String::new(), format!("{err}\n")),
    };
    let mut out = String::new();
    let mut all_passed = true;
    for (name, passed) in results {
        if !passed {
            all_passed = false;
        }
        out.push_str(if passed { "PASS " } else { "FAIL " });
        out.push_str(name);
        out.push('\n');
    }
    let code = if all_passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    };
    (code, out, String::new())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut buf = String::new();
    if args.is_empty() && io::stdin().read_to_string(&mut buf).is_err() {
        eprintln!("failed to read stdin");
        return ExitCode::FAILURE;
    }
    let (code, stdout, stderr) = run(&args, &buf);
    if !stdout.is_empty() {
        print!("{stdout}");
    }
    if !stderr.is_empty() {
        eprint!("{stderr}");
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_flag_prints_prompt_and_unknown_args_exit_two() {
        let (code, out, err) = run(&["--prompt".into()], "");
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(out.contains("LOWEST_BASE: <amount> on <date>"));
        assert!(err.is_empty());

        let (code, out, err) = run(&["--bad".into()], "");
        assert_eq!(code, ExitCode::from(2));
        assert!(out.is_empty());
        assert!(err.contains("usage:"));
    }

    #[test]
    fn grades_passing_and_failing_replies_identically_to_python() {
        let passing = concat!(
            "Reasoning...\n",
            "LOWEST_BASE: $16,800.00 on 2026-10-07\n",
            "FIRST_NEGATIVE_DELAYED: 2026-10-28\n",
            "LOWEST_DELAYED: -$25,160 on 2026-11-06\n",
            "OCTOBER_CLOSE_DELAYED: ($11,960.00)\n",
            "PROFIT_CHANGED: no\n",
        );
        let (code, out, _) = run(&[], passing);
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(out.matches("PASS ").count(), 5);

        let crlf_passing = passing.replace('\n', "\r\n");
        let (code, out, _) = run(&[], &crlf_passing);
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(out.matches("PASS ").count(), 5);

        let failing = "LOWEST_BASE: $16,800 on 2026-10-07\nPROFIT_CHANGED: yes\n";
        let (code, out, _) = run(&[], failing);
        assert_eq!(code, ExitCode::FAILURE);
        assert_eq!(out.matches("PASS ").count(), 1);
        assert_eq!(out.matches("FAIL ").count(), 4);
    }
}
