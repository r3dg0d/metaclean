//! `privsec.report/v1` envelope (see privsec-tools docs/schema).

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;

pub const SCHEMA: &str = "privsec.report/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Succeeded,
    Partial,
    Failed,
    Unavailable,
    #[allow(dead_code)]
    Unverified,
    #[allow(dead_code)]
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Informational,
    AttentionRecommended,
    #[allow(dead_code)]
    ConfigurationIssue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Observed,
    Unavailable,
    #[allow(dead_code)]
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    High,
    Medium,
    #[allow(dead_code)]
    Low,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Completed,
    Failed,
    Skipped,
    #[allow(dead_code)]
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct Evidence {
    pub source: String,
    pub observation: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub id: String,
    pub title: String,
    pub severity: Severity,
    pub status: Status,
    pub confidence: Confidence,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<Evidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limitation: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remediation_hints: Vec<String>,
    pub check: String,
    /// Extension: the file this finding is about (findings are keyed by
    /// `id` + `path`).
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    pub duration_ms: u64,
    pub findings: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Operation {
    pub id: String,
    pub kind: String,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrorItem {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report<X: Serialize> {
    pub schema: &'static str,
    pub tool: &'static str,
    pub version: &'static str,
    pub operation: Operation,
    pub state: State,
    pub checks: Vec<Check>,
    pub findings: Vec<Finding>,
    pub limitations: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<ErrorItem>,
    /// Extension (additive): tool-specific detail.
    #[serde(flatten)]
    pub extra: X,
}

pub fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn operation(kind: &str, started: DateTime<Utc>) -> Operation {
    let finished = Utc::now();
    Operation {
        // Unique per run: start time to the nanosecond plus the process id.
        id: format!(
            "metaclean-{}-{}",
            started.format("%Y%m%dT%H%M%S%.9fZ"),
            std::process::id()
        ),
        kind: kind.into(),
        started_at: rfc3339(started),
        finished_at: rfc3339(finished),
        duration_ms: (finished - started).num_milliseconds().max(0) as u64,
    }
}
