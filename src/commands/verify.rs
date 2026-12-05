//! `verify`: check files for removable metadata; `--json` emits
//! `privsec.report/v1`.

use super::inspect::{inspect_file, FileInspection};
use crate::policy::Selected;
use crate::report::{
    self, Check, CheckState, Confidence, ErrorItem, Evidence, Finding, Severity, State, Status,
};
use crate::util::config::AppConfig;
use crate::util::output::OutputOpts;
use crate::util::walk::Target;
use anyhow::Result;
use chrono::Utc;
use serde::Serialize;
use std::time::Instant;

#[derive(Serialize)]
struct FileVerdict {
    path: String,
    /// `clean`, `metadata_remaining`, `unsupported` or `failed`.
    status: &'static str,
    kind: Option<String>,
    tool: Option<String>,
    remaining: usize,
    kept: usize,
    content: usize,
    thumbnails: usize,
    categories: Vec<super::inspect::CategoryCount>,
}

#[derive(Serialize)]
struct Extra<'a> {
    policy: &'a Selected,
    files: Vec<FileVerdict>,
}

const LIMITATIONS: &[&str] = &[
    "Only metadata containers metaclean (or exiftool, if used) can parse are checked; pixels, audio, document text and anything visible can still identify a person.",
    "Document content (PDF annotations/attachments/JavaScript, Office comments and tracked-change authors) is reported but never removed.",
    "Files metaclean has no inspector for are reported as unavailable, not as clean.",
];

fn finding(id: String, title: String, sev: Severity, path: &str) -> Finding {
    Finding {
        id,
        title,
        severity: sev,
        status: Status::Observed,
        confidence: Confidence::High,
        evidence: vec![],
        limitation: None,
        remediation_hints: vec![],
        check: "metadata".into(),
        path: path.into(),
    }
}

fn findings_for(fi: &FileInspection, show_values: bool) -> Vec<Finding> {
    let mut out = Vec::new();
    let p = fi.path.as_str();
    match fi.status {
        "unsupported" => {
            let mut f = finding(
                "format.unsupported".into(),
                format!(
                    "No metadata inspector for {}; its metadata state is unknown",
                    fi.kind.as_deref().unwrap_or("this file type")
                ),
                Severity::AttentionRecommended,
                p,
            );
            f.status = Status::Unavailable;
            f.evidence.push(Evidence {
                source: p.into(),
                observation: fi.error.clone().unwrap_or_default(),
            });
            f.remediation_hints = vec!["Install exiftool for broader inspection support.".into()];
            out.push(f);
            return out;
        }
        "failed" => {
            let mut f = finding(
                "file.unreadable".into(),
                "File could not be inspected; its metadata state is unknown".into(),
                Severity::AttentionRecommended,
                p,
            );
            f.status = Status::Unavailable;
            f.evidence.push(Evidence {
                source: p.into(),
                observation: fi.error.clone().unwrap_or_default(),
            });
            out.push(f);
            return out;
        }
        _ => {}
    }
    let conf = if fi.tool.as_deref() == Some("builtin") {
        Confidence::High
    } else {
        Confidence::Medium
    };
    let source = format!("{p} ({})", fi.tool.as_deref().unwrap_or("?"));
    for c in &fi.categories {
        let fields: Vec<String> = fi
            .fields
            .iter()
            .filter(|f| f.category == c.category)
            .map(|f| {
                if show_values {
                    format!("{} = {}", f.key, f.value)
                } else {
                    f.key.clone()
                }
            })
            .collect();
        let (id, title, sev) = match c.disposition {
            "remove" => (
                format!("metadata.remaining.{}", c.category),
                format!(
                    "{} removable {} metadata field(s) present",
                    c.count, c.category
                ),
                Severity::AttentionRecommended,
            ),
            "keep" => (
                format!("metadata.kept.{}", c.category),
                format!(
                    "{} {} field(s) kept by the selected policy",
                    c.count, c.category
                ),
                Severity::Informational,
            ),
            _ => (
                "content.present".into(),
                format!(
                    "{} document content item(s) that metaclean never removes",
                    c.count
                ),
                Severity::Informational,
            ),
        };
        let mut f = finding(id, title, sev, p);
        f.confidence = conf;
        f.evidence.push(Evidence {
            source: source.clone(),
            observation: fields.join("; "),
        });
        match c.disposition {
            "remove" => f.remediation_hints = vec![format!("metaclean scrub {p}")],
            "content" => {
                f.limitation =
                    Some("Review and remove document content in the authoring application.".into())
            }
            _ => {}
        }
        out.push(f);
    }
    if !fi.thumbnails.is_empty() {
        let mut f = finding(
            "metadata.embedded_thumbnail".into(),
            format!(
                "{} embedded thumbnail/preview image(s) present",
                fi.thumbnails.len()
            ),
            Severity::AttentionRecommended,
            p,
        );
        f.confidence = conf;
        f.evidence.push(Evidence {
            source: source.clone(),
            observation: fi
                .thumbnails
                .iter()
                .map(|t| t.location.clone())
                .collect::<Vec<_>>()
                .join("; "),
        });
        f.limitation = Some(
            "A thumbnail can show content from before the image was cropped or edited.".into(),
        );
        f.remediation_hints = vec![format!("metaclean scrub {p}")];
        out.push(f);
    }
    if !out
        .iter()
        .any(|f| f.severity == Severity::AttentionRecommended)
    {
        let mut f = finding(
            "metadata.none_removable".into(),
            "No removable metadata found".into(),
            Severity::Informational,
            p,
        );
        f.confidence = conf;
        f.evidence.push(Evidence {
            source,
            observation: "re-scan found no removable fields under the selected policy".into(),
        });
        f.limitation = Some("Only metadata containers metaclean can parse were checked.".into());
        out.push(f);
    }
    out
}

pub fn run(
    out: &OutputOpts,
    cfg: &AppConfig,
    sel: &Selected,
    files: &[Target],
    show_values: bool,
) -> Result<i32> {
    let started = Utc::now();
    let mut checks = Vec::new();
    let mut findings = Vec::new();
    let mut verdicts = Vec::new();
    let mut errors = Vec::new();
    let mut inspections = Vec::new();
    for (i, t) in files.iter().enumerate() {
        let t0 = Instant::now();
        let fi = inspect_file(cfg, sel, &t.path);
        let fnd = findings_for(&fi, show_values);
        let remaining = fi
            .categories
            .iter()
            .filter(|c| c.disposition == "remove")
            .map(|c| c.count)
            .sum::<usize>();
        let sum = |d: &str| {
            fi.categories
                .iter()
                .filter(|c| c.disposition == d)
                .map(|c| c.count)
                .sum::<usize>()
        };
        let status = match fi.status {
            "inspected" if remaining == 0 && fi.thumbnails.is_empty() => "clean",
            "inspected" => "metadata_remaining",
            s => s,
        };
        out.progress("verify", i + 1, files.len(), &fi.path, status);
        checks.push(Check {
            name: format!("verify:{}", fi.path),
            state: match fi.status {
                "inspected" => CheckState::Completed,
                "unsupported" => CheckState::Skipped,
                _ => CheckState::Failed,
            },
            duration_ms: t0.elapsed().as_millis() as u64,
            findings: fnd.len(),
            error: fi.error.clone(),
        });
        if fi.status == "failed" {
            errors.push(ErrorItem {
                code: "file_unreadable".into(),
                message: format!("{}: {}", fi.path, fi.error.clone().unwrap_or_default()),
            });
        }
        verdicts.push(FileVerdict {
            path: fi.path.clone(),
            status,
            kind: fi.kind.clone(),
            tool: fi.tool.clone(),
            remaining,
            kept: sum("keep"),
            content: sum("content"),
            thumbnails: fi.thumbnails.len(),
            categories: fi.categories.clone(),
        });
        findings.extend(fnd);
        inspections.push(fi);
    }
    let n = verdicts.len();
    let ok = verdicts
        .iter()
        .filter(|v| v.status == "clean" || v.status == "metadata_remaining")
        .count();
    let unsupported = verdicts
        .iter()
        .filter(|v| v.status == "unsupported")
        .count();
    let failed = verdicts.iter().filter(|v| v.status == "failed").count();
    let state = if ok == n {
        State::Succeeded
    } else if ok > 0 {
        State::Partial
    } else if unsupported == n {
        State::Unavailable
    } else {
        State::Failed
    };
    let code = if failed > 0 {
        1
    } else if verdicts.iter().any(|v| v.status == "metadata_remaining") {
        3
    } else if unsupported > 0 {
        4
    } else {
        0
    };
    let rep = report::Report {
        schema: report::SCHEMA,
        tool: "metaclean",
        version: env!("CARGO_PKG_VERSION"),
        operation: report::operation("verify", started),
        state,
        checks,
        findings,
        limitations: LIMITATIONS
            .iter()
            .map(|s| s.to_string())
            .chain((!show_values).then(|| {
                "Metadata values are not included in this report (use --show-values, or `metaclean inspect`).".to_string()
            }))
            .collect(),
        errors,
        extra: Extra {
            policy: sel,
            files: verdicts,
        },
    };
    out.emit_or_human(&rep, || {
        let mut s = String::new();
        for (v, fi) in rep.extra.files.iter().zip(&inspections) {
            let label = match v.status {
                "clean" => "no removable metadata found",
                "metadata_remaining" => "removable metadata present",
                "unsupported" => "UNSUPPORTED (state unknown)",
                _ => "FAILED (state unknown)",
            };
            s.push_str(&format!(
                "verify: {} [{}] — {label}\n",
                v.path,
                v.kind.as_deref().unwrap_or("?")
            ));
            if let Some(e) = &fi.error {
                s.push_str(&format!("  error: {e}\n"));
            }
            for f in &fi.fields {
                let d = crate::scrub::engine::disposition(&sel.policy(), &f.category);
                let label = match d {
                    "remove" => "remaining",
                    "keep" => "kept (policy)",
                    _ => "content (never removed)",
                };
                if d == "remove" && show_values {
                    s.push_str(&format!(
                        "  {label}: [{}] {} = {}\n",
                        f.category, f.key, f.value
                    ));
                } else {
                    s.push_str(&format!("  {label}: [{}] {}\n", f.category, f.key));
                }
            }
            for t in &fi.thumbnails {
                s.push_str(&format!("  thumbnail: {}\n", t.location));
            }
        }
        s.push_str(&format!(
            "policy {}: {} file(s), {} clean, {} with metadata, {} unsupported, {} failed",
            sel.name,
            n,
            rep.extra
                .files
                .iter()
                .filter(|v| v.status == "clean")
                .count(),
            rep.extra
                .files
                .iter()
                .filter(|v| v.status == "metadata_remaining")
                .count(),
            unsupported,
            failed
        ));
        s
    })?;
    Ok(code)
}
