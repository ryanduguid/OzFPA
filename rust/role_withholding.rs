//! Regular pay forecasts using a caller-selected Australian Tax Calculators binary.
use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use yaml_serde::Value;

use crate::{
    RolePayment,
    driver_snapshot::objects,
    inputs::{date, name, space},
    role_payments::{cents, decimal, decimal_spelling},
};

#[derive(Deserialize)]
struct Pays(#[serde(deserialize_with = "objects")] Vec<Pay>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pay {
    role_name: String,
    #[serde(deserialize_with = "date")]
    payday: NaiveDate,
    earnings: String,
    pay_period: String,
    scale: u8,
    scope_confirmed: bool,
}

/// Rows for settlement-events and the calculator's complete replies, in input order.
#[derive(Debug, Serialize)]
pub struct WithholdingReport {
    pub role_withholding: Vec<RolePayment>,
    pub evidence_json: Vec<String>,
}

impl Pay {
    fn validate(&mut self) -> Result<(), String> {
        name(&self.role_name)?;
        self.earnings = amount(&self.earnings)?;
        if !matches!(
            self.pay_period.as_str(),
            "weekly" | "fortnightly" | "monthly"
        ) {
            return Err("pay_period must be weekly, fortnightly or monthly".into());
        }
        if !matches!(self.scale, 1 | 2 | 3 | 5 | 6) {
            return Err("scale must be 1, 2, 3, 5 or 6".into());
        }
        if !self.scope_confirmed {
            return Err("regular-pay scope must be explicitly confirmed for each role".into());
        }
        Ok(())
    }

    fn year(&self) -> String {
        let start = self.payday.year() - i32::from(self.payday.month() < 7);
        format!("{start}-{:02}", (start + 1) % 100)
    }

    fn request(&self) -> String {
        serde_json::json!({
            "earnings": self.earnings, "pay_period": self.pay_period,
            "scale": self.scale, "year": self.year(), "scope_confirmed": true
        })
        .to_string()
    }

    fn check_response(&self, body: &Value, version: &str) -> Result<String, String> {
        let scale = &body["rates"]["scale"];
        let expected_scale = self.scale.to_string();
        if body["engine"] != "australian-tax-calculators"
            || body["engine_version"] != version
            || body["calculation"] != "payg_withholding"
            || body["period"] != format!("{} {}", self.year(), self.pay_period)
            || scale.as_str() != Some(expected_scale.as_str())
        {
            return Err(format!(
                "calculator identity, version, calculation, period or scale does not match: {} {}, {} {} scale {}",
                text(&body["engine"]),
                text(&body["engine_version"]),
                text(&body["calculation"]),
                text(&body["period"]),
                text(scale)
            ));
        }
        if !["warnings", "sources"].iter().all(|key| {
            body[*key]
                .as_sequence()
                .is_some_and(|items| !items.is_empty() && items.iter().all(nonblank))
        }) || !nonblank(&body["source_checked"])
            || !nonblank(&body["scope"])
        {
            return Err("calculator response is missing source or scope evidence".into());
        }
        let value = body["amounts"]["withholding"]
            .as_str()
            .ok_or("calculator withholding must be an AUD decimal string")?;
        let tax = cents(value)?;
        if &tax % 100_u8 != 0_u8.into() {
            return Err(format!(
                "calculator withholding must be whole dollars, got {value}"
            ));
        }
        if tax > cents(&self.earnings)? {
            return Err("withholding cannot exceed the role's earnings".into());
        }
        amount(value)
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("None")
}

fn nonblank(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| !s.trim_matches(space).is_empty())
}

// Python constructs the request from str(Decimal). Preserve signed zero and
// trailing cents, including when a decimal exponent moves the point.
fn amount(value: &str) -> Result<String, String> {
    cents(value)?;
    let (digits, scale) = decimal(value).expect("validated cents");
    let mut s = digits.to_string();
    if scale < 0 {
        let exponent = (s.len() as i64 - 1)
            .checked_sub(scale)
            .ok_or("exponent exceeds the role amount range")?;
        if s.len() > 1 {
            s.insert(1, '.');
        }
        s.push_str(&format!("E+{exponent}"));
    } else if scale > 0 {
        let width = scale as usize + 1;
        s = format!("{s:0>width$}");
        s.insert(s.len() - scale as usize, '.');
    }
    if decimal_spelling(value).starts_with('-') {
        s.insert(0, '-');
    }
    Ok(s)
}

struct Reply {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

impl Reply {
    fn body(&self, pay: &Pay) -> Result<Value, String> {
        // The JSON parser enforces JSON syntax. Mapping rejects duplicate
        // keys recursively, even in evidence fields unknown to this version.
        let body: Value = serde_json::from_str(&self.stdout).map_err(|_| {
            if self.status.success() {
                "calculator returned invalid JSON".to_owned()
            } else {
                let reason = self.stderr.trim().lines().next().unwrap_or("no output");
                format!(
                    "calculator exited {}: {reason}",
                    self.status.code().unwrap_or(-1)
                )
            }
        })?;
        if !body.is_mapping() {
            return Err("calculator response must be a JSON object".into());
        }
        if !self.status.success() || body["ok"].as_bool() != Some(true) {
            return Err(format!(
                "calculator refused withholding for {} on {}: {}: {}",
                pay.role_name,
                pay.payday,
                body["code"].as_str().unwrap_or("process.failed"),
                body["message"].as_str().unwrap_or("no message")
            ));
        }
        Ok(body)
    }
}

const STREAM_LIMIT: u64 = 1024 * 1024;

fn check_size(bytes: u64) -> io::Result<()> {
    if bytes > STREAM_LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn read_stream(mut stream: File) -> io::Result<String> {
    stream.rewind()?;
    let mut text = String::new();
    check_size(stream.take(STREAM_LIMIT + 1).read_to_string(&mut text)? as u64)?;
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn exchange(
    child: &mut Child,
    request: &str,
    timeout: Duration,
    stdout: File,
    stderr: File,
) -> io::Result<Reply> {
    let start = Instant::now();
    let sent = child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(request.as_bytes());
    let remaining = || timeout.saturating_sub(start.elapsed());
    let status = loop {
        if remaining().is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        check_size(stdout.metadata()?.len().max(stderr.metadata()?.len()))?;
        thread::sleep(remaining().min(Duration::from_millis(1)));
    };
    if status.success() {
        sent?;
    }
    Ok(Reply {
        status,
        stdout: read_stream(stdout)?,
        stderr: read_stream(stderr)?,
    })
}

fn invoke(executable: &Path, request: &str, timeout: Duration) -> io::Result<Reply> {
    // An inherited pipe can keep a reader thread blocked after the calculator
    // exits. These unnamed files close automatically with their last handle.
    let stdout = tempfile::tempfile()?;
    let stderr = tempfile::tempfile()?;
    let mut child = Command::new(executable)
        .args(["payg-withholding", "--refusal-json"])
        .stdin(Stdio::piped())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        .spawn()?;
    let result = exchange(&mut child, request, timeout, stdout, stderr);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn check_executable(executable: &Path) -> Result<(), &'static str> {
    const INVALID: &str = "executable must identify an existing absolute local file";
    if !executable.is_absolute() {
        return Err(INVALID);
    }
    #[cfg(windows)]
    {
        if !executable
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err("choose the local calculator .exe");
        }
        crate::workspace_windows::check_creation(executable)
            .map_err(|_| "calculator must be on a local Windows drive")?;
    }
    executable.is_file().then_some(()).ok_or(INVALID)
}

/// Calculate explicitly confirmed regular pays with a trusted local executable.
///
/// The JSON array supplies role_name, payday, earnings (quoted AUD), pay_period,
/// scale and scope_confirmed per pay. The caller verifies the executable's
/// origin. Each call has its own timeout. Any refusal fails the entire batch.
pub fn calculate_role_withholding(
    payments_json: &str,
    executable: &Path,
    engine_version: &str,
    timeout: Duration,
) -> Result<WithholdingReport, String> {
    check_executable(executable)?;
    if engine_version.trim_matches(space).is_empty() {
        return Err("engine_version must be explicitly pinned".into());
    }
    if timeout.is_zero() {
        return Err("timeout must be finite and greater than 0".into());
    }
    let Pays(mut pays) = serde_json::from_str(payments_json).map_err(|e| e.to_string())?;
    for pay in &mut pays {
        pay.validate()?;
    }
    let mut role_withholding = Vec::with_capacity(pays.len());
    let mut evidence_json = Vec::with_capacity(pays.len());
    for pay in pays {
        let reply = invoke(executable, &pay.request(), timeout)
            .map_err(|_| "local withholding calculator could not complete")?;
        let withholding = pay.check_response(&reply.body(&pay)?, engine_version)?;
        role_withholding.push(RolePayment {
            role_name: pay.role_name,
            payday: pay.payday,
            earnings: pay.earnings,
            withholding,
        });
        evidence_json.push(reply.stdout);
    }
    Ok(WithholdingReport {
        role_withholding,
        evidence_json,
    })
}
