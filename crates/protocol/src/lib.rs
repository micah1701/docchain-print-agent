//! The wire contract between Doc Chain and a print agent, protocol version 1.
//!
//! Mirrors `@docchain/print-protocol` (zod) in Doc Chain; `contract/` holds the
//! JSON Schema and sample messages generated there, and the tests parse every
//! one. serde checks the shape; [`Validate`] checks the rules the schema adds
//! (lengths, ranges, URI and time formats). Unknown fields in server messages
//! are ignored, as the contract requires.

use serde::{Deserialize, Serialize};

/// Bumped by Doc Chain on any change an older agent would misread.
pub const PROTOCOL_VERSION: u32 = 1;
/// Request header carrying [`PROTOCOL_VERSION`].
pub const PROTOCOL_HEADER: &str = "x-docchain-print-protocol";
/// Request header naming this running copy of the agent, so the server gives
/// each job to one copy even when two run with the same key.
pub const INSTANCE_HEADER: &str = "x-docchain-agent-instance";
/// `AgentProblem.code` when another copy of the agent holds the job: leave it, report nothing.
pub const JOB_CLAIMED: &str = "job_claimed";
/// Where the agent routes live, under the configured API URL.
pub const ROUTE_PREFIX: &str = "/v1/agent";

/// Paths under [`ROUTE_PREFIX`].
pub mod routes {
    pub const PRINTERS: &str = "/printers";
    pub const JOBS: &str = "/jobs";
    pub const KEYRING: &str = "/keyring";

    pub fn job(job_id: &str) -> String {
        format!("/jobs/{}", encode(job_id))
    }
    pub fn job_pdf(job_id: &str) -> String {
        format!("/jobs/{}/pdf", encode(job_id))
    }
    pub fn job_status(job_id: &str) -> String {
        format!("/jobs/{}/status", encode(job_id))
    }

    /// Percent-encodes everything but unreserved characters, as JavaScript's
    /// `encodeURIComponent` does for the IDs Doc Chain uses.
    fn encode(segment: &str) -> String {
        let mut out = String::with_capacity(segment.len());
        for byte in segment.bytes() {
            if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
                out.push(byte as char);
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    }
}

/// The rules beyond shape: what zod's `.min`, `.max`, `.regex` and refinements check.
pub trait Validate {
    fn validate(&self) -> Result<(), String>;
}

/// How the agent reaches a printer.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PrinterConnection {
    /// An `ipp://` or `ipps://` URI.
    Ipp { uri: String },
    /// A print queue on the agent's host (a Windows printer name, or CUPS later).
    Queue { name: String },
}

impl Validate for PrinterConnection {
    fn validate(&self) -> Result<(), String> {
        match self {
            Self::Ipp { uri } => {
                let rest = uri
                    .strip_prefix("ipps://")
                    .or_else(|| uri.strip_prefix("ipp://"));
                match rest {
                    Some(rest) if !rest.is_empty() && !rest.chars().any(char::is_whitespace) => {
                        Ok(())
                    }
                    _ => Err(format!("{uri:?} is not an ipp:// or ipps:// URI")),
                }
            }
            Self::Queue { name } => text("queue name", name, 1, 200),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrinterState {
    Idle,
    Processing,
    Stopped,
    #[default]
    Unknown,
}

/// A printer the agent can see, as it reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPrinter {
    pub connection: PrinterConnection,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub make_model: Option<String>,
    #[serde(default)]
    pub state: PrinterState,
}

impl Validate for AgentPrinter {
    fn validate(&self) -> Result<(), String> {
        self.connection.validate()?;
        text("printer name", &self.name, 1, 200)?;
        if let Some(make_model) = &self.make_model {
            text("makeModel", make_model, 0, 200)?;
        }
        Ok(())
    }
}

/// `PUT /printers`: everything the agent reaches now; also its heartbeat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportPrinters {
    pub agent_version: String,
    pub printers: Vec<AgentPrinter>,
}

impl Validate for ReportPrinters {
    fn validate(&self) -> Result<(), String> {
        text("agentVersion", &self.agent_version, 1, 50)?;
        if self.printers.len() > 500 {
            return Err("at most 500 printers".into());
        }
        self.printers.iter().try_for_each(Validate::validate)
    }
}

/// `managed`: the server stamps the copies. `e2e`: the agent must decrypt and stamp them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobMode {
    Managed,
    E2e,
}

/// One job waiting for this agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentJob {
    pub job_id: String,
    pub printer_id: String,
    pub connection: PrinterConnection,
    pub mode: JobMode,
    pub copies: u32,
    /// Pages in each copy.
    pub page_count: u32,
    pub queued_at: String,
}

impl Validate for AgentJob {
    fn validate(&self) -> Result<(), String> {
        id("jobId", &self.job_id)?;
        id("printerId", &self.printer_id)?;
        self.connection.validate()?;
        if !(1..=100).contains(&self.copies) {
            return Err(format!("copies is 1 to 100, not {}", self.copies));
        }
        if self.page_count < 1 {
            return Err("pageCount is at least 1".into());
        }
        time("queuedAt", &self.queued_at)
    }
}

/// `GET /jobs?wait=<seconds>`, a long poll.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobList {
    pub jobs: Vec<AgentJob>,
    /// Seconds to wait before polling again when the list is empty.
    #[serde(default)]
    pub retry_after: u32,
}

impl Validate for JobList {
    fn validate(&self) -> Result<(), String> {
        if self.retry_after > 3600 {
            return Err("retryAfter is at most 3600".into());
        }
        self.jobs.iter().try_for_each(Validate::validate)
    }
}

/// `GET /jobs/{jobId}`: how to produce the pages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum JobContent {
    #[serde(rename_all = "camelCase")]
    Managed {
        job_id: String,
        /// The stamped copies, one after another, under [`ROUTE_PREFIX`].
        pdf_path: String,
        /// Lowercase hex SHA-256 of that PDF.
        sha256: String,
    },
    /// End-to-end: what to decrypt and stamp. Not supported by this agent yet,
    /// so only the job ID is read.
    #[serde(rename_all = "camelCase")]
    E2e {
        job_id: String,
        #[serde(flatten)]
        rest: serde_json::Map<String, serde_json::Value>,
    },
}

impl Validate for JobContent {
    fn validate(&self) -> Result<(), String> {
        match self {
            Self::Managed {
                job_id,
                pdf_path,
                sha256,
            } => {
                id("jobId", job_id)?;
                if !pdf_path.starts_with('/') {
                    return Err("pdfPath starts with /".into());
                }
                let hex = sha256.len() == 64
                    && sha256
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
                if hex {
                    Ok(())
                } else {
                    Err("sha256 is 64 lowercase hex digits".into())
                }
            }
            Self::E2e { job_id, .. } => id("jobId", job_id),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Sent,
    Printed,
    Failed,
}

/// `POST /jobs/{jobId}/status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusReport {
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The printer's own job ID, when it gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printer_job_id: Option<String>,
    pub at: String,
}

impl Validate for StatusReport {
    fn validate(&self) -> Result<(), String> {
        if let Some(detail) = &self.detail {
            text("detail", detail, 0, 2000)?;
        }
        if self.status == Status::Failed
            && self.detail.as_deref().is_none_or(|d| d.trim().is_empty())
        {
            return Err("a failure says why (detail)".into());
        }
        if let Some(job) = &self.printer_job_id {
            text("printerJobId", job, 0, 200)?;
        }
        time("at", &self.at)
    }
}

/// The answer to an accepted [`StatusReport`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusAccepted {
    pub job_id: String,
    pub status: String,
}

impl Validate for StatusAccepted {
    fn validate(&self) -> Result<(), String> {
        id("jobId", &self.job_id)?;
        text("status", &self.status, 1, usize::MAX)
    }
}

/// `GET /keyring`: the organization's encryption mode (and, end-to-end, the agent's key).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentKeyring {
    pub mode: JobMode,
    pub user_id: String,
    pub key: Option<serde_json::Value>,
}

impl Validate for AgentKeyring {
    fn validate(&self) -> Result<(), String> {
        id("userId", &self.user_id)
    }
}

/// Any refusal: a message a person can act on, and sometimes a `code`
/// (`protocol_version` with HTTP 426).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentProblem {
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl Validate for AgentProblem {
    fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

fn text(name: &str, value: &str, min: usize, max: usize) -> Result<(), String> {
    let length = value.encode_utf16().count(); // zod counts UTF-16 code units
    if length < min || length > max {
        return Err(format!("{name} is {min} to {max} characters"));
    }
    Ok(())
}

fn id(name: &str, value: &str) -> Result<(), String> {
    text(name, value, 1, 200)
}

/// An ISO 8601 date-time with seconds and `Z` or an offset, as zod's
/// `z.iso.datetime({ offset: true })` accepts.
fn time(name: &str, value: &str) -> Result<(), String> {
    if is_iso_time(value) {
        Ok(())
    } else {
        Err(format!("{name} is an ISO time with Z or an offset"))
    }
}

fn is_iso_time(value: &str) -> bool {
    let b = value.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        b.get(range)
            .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
    };
    let num = |range: std::ops::Range<usize>| value[range].parse::<u32>().unwrap_or(99);
    if b.len() < 20
        || !digits(0..4)
        || b[4] != b'-'
        || !digits(5..7)
        || b[7] != b'-'
        || !digits(8..10)
    {
        return false;
    }
    if b[10] != b'T'
        || !digits(11..13)
        || b[13] != b':'
        || !digits(14..16)
        || b[16] != b':'
        || !digits(17..19)
    {
        return false;
    }
    let (month, day) = (num(5..7), num(8..10));
    let year = num(0..4);
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    if day < 1 || day > days || num(11..13) > 23 || num(14..16) > 59 || num(17..19) > 59 {
        return false;
    }
    let mut rest = &value[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let count = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if count == 0 {
            return false;
        }
        rest = &fraction[count..];
    }
    match rest.as_bytes() {
        b"Z" => true,
        [sign, h1, h2, b':', m1, m2] if (*sign == b'+' || *sign == b'-') => {
            [h1, h2, m1, m2].iter().all(|c| c.is_ascii_digit())
                && rest[1..3].parse::<u32>().is_ok_and(|h| h <= 23)
                && rest[4..6].parse::<u32>().is_ok_and(|m| m <= 59)
        }
        _ => false,
    }
}

/// Parses a message by its contract name and checks it.
pub fn parse_message(name: &str, json: &str) -> Result<(), String> {
    fn check<T: serde::de::DeserializeOwned + Validate>(json: &str) -> Result<(), String> {
        serde_json::from_str::<T>(json)
            .map_err(|e| e.to_string())?
            .validate()
    }
    match name {
        "PrinterConnection" => check::<PrinterConnection>(json),
        "AgentPrinter" => check::<AgentPrinter>(json),
        "ReportPrinters" => check::<ReportPrinters>(json),
        "AgentJob" => check::<AgentJob>(json),
        "JobList" => check::<JobList>(json),
        "JobContent" => check::<JobContent>(json),
        "StatusReport" => check::<StatusReport>(json),
        "StatusAccepted" => check::<StatusAccepted>(json),
        "AgentKeyring" => check::<AgentKeyring>(json),
        "AgentProblem" => check::<AgentProblem>(json),
        other => Err(format!("this agent does not model {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        for ok in [
            "2026-12-08T14:30:00Z",
            "2026-12-08T14:30:00.250+01:00",
            "2024-02-29T00:00:00-05:00",
        ] {
            assert!(is_iso_time(ok), "{ok}");
        }
        for bad in [
            "2026-12-08T14:30:00",
            "2026-02-29T00:00:00Z",
            "2026-12-08 14:30:00Z",
            "2026-12-08T24:00:00Z",
            "2026-12-08T14:30:00.Z",
        ] {
            assert!(!is_iso_time(bad), "{bad}");
        }
    }

    #[test]
    fn route_paths_encode_ids() {
        assert_eq!(routes::job_pdf("a b/c"), "/jobs/a%20b%2Fc/pdf");
    }

    #[test]
    fn status_report_leaves_out_empty_fields() {
        let report = StatusReport {
            status: Status::Printed,
            detail: None,
            printer_job_id: None,
            at: "2026-12-08T14:30:00Z".into(),
        };
        assert_eq!(
            serde_json::to_string(&report).unwrap(),
            r#"{"status":"printed","at":"2026-12-08T14:30:00Z"}"#
        );
    }
}
