//! `backups list|restore|prune`.

use crate::scrub::backups::{self, BackupEntry, RestoreOutcome};
use crate::util::config::AppConfig;
use crate::util::output::OutputOpts;
use crate::util::xdg::XdgPaths;
use anyhow::Result;
use chrono::Utc;
use serde::Serialize;
use std::path::Path;

#[derive(Serialize)]
struct Retention {
    keep_count: usize,
    max_age_days: u64,
}

#[derive(Serialize)]
struct List<'a> {
    schema_version: u32,
    backup_dir: String,
    retention: Retention,
    verified: bool,
    backups: &'a [BackupEntry],
}

pub fn list(out: &OutputOpts, cfg: &AppConfig, paths: &XdgPaths, verify: bool) -> Result<i32> {
    let entries = backups::list(&paths.backup_dir, verify, cfg.max_bytes())?;
    let l = List {
        schema_version: 1,
        backup_dir: paths.backup_dir.display().to_string(),
        retention: Retention {
            keep_count: cfg.backup_keep_count,
            max_age_days: cfg.backup_max_age_days,
        },
        verified: verify,
        backups: &entries,
    };
    out.emit_or_human(&l, || {
        let mut s = format!("{} backup(s) in {}\n", entries.len(), l.backup_dir);
        for e in &entries {
            s.push_str(&format!(
                "{}  {}  {} bytes  {}{}{}\n",
                e.id,
                e.created_at.format("%Y-%m-%d %H:%M:%S"),
                e.size,
                e.original_path
                    .as_deref()
                    .unwrap_or("(legacy: original path unknown)"),
                e.integrity
                    .map(|i| format!("  integrity={i}"))
                    .unwrap_or_default(),
                e.original_state
                    .map(|i| format!("  original={i}"))
                    .unwrap_or_default(),
            ));
            if let Some(err) = &e.record_error {
                s.push_str(&format!("    record error: {err}\n"));
            }
        }
        s
    })?;
    // A corrupt backup needs attention.
    Ok(
        if entries
            .iter()
            .any(|e| e.integrity == Some("mismatch") || e.record_error.is_some())
        {
            3
        } else {
            0
        },
    )
}

pub fn restore(
    out: &OutputOpts,
    cfg: &AppConfig,
    paths: &XdgPaths,
    id: &str,
    to: Option<&Path>,
    dry_run: bool,
) -> Result<i32> {
    let r = backups::restore(&paths.backup_dir, id, to, dry_run, cfg.max_bytes())?;
    out.emit_or_human(&r, || {
        format!(
            "{:?}: {} -> {}\n{}",
            r.outcome,
            r.id,
            r.target.as_deref().unwrap_or("?"),
            r.detail
        )
    })?;
    Ok(match r.outcome {
        RestoreOutcome::Refused => 3,
        RestoreOutcome::Restored if !r.verified => 1,
        _ => 0,
    })
}

#[derive(Serialize)]
struct Prune<'a> {
    schema_version: u32,
    retention: Retention,
    /// `planned` (no --yes / --dry-run) or `deleted`.
    status: &'static str,
    candidates: &'a [BackupEntry],
    deleted: Vec<String>,
    kept: usize,
}

pub fn prune(
    out: &OutputOpts,
    cfg: &AppConfig,
    paths: &XdgPaths,
    keep: Option<usize>,
    older_than_days: Option<u64>,
    yes: bool,
    dry_run: bool,
) -> Result<i32> {
    let ret = Retention {
        keep_count: keep.unwrap_or(cfg.backup_keep_count),
        max_age_days: older_than_days.unwrap_or(cfg.backup_max_age_days),
    };
    let entries = backups::list(&paths.backup_dir, false, cfg.max_bytes())?;
    let plan = backups::prune_plan(&entries, ret.keep_count, ret.max_age_days, Utc::now());
    let execute = yes && !dry_run;
    let deleted = if execute && !plan.is_empty() {
        backups::prune(&paths.backup_dir, &plan)?
    } else {
        vec![]
    };
    let p = Prune {
        schema_version: 1,
        status: if execute { "deleted" } else { "planned" },
        kept: entries.len() - deleted.len(),
        retention: ret,
        candidates: &plan,
        deleted,
    };
    out.emit_or_human(&p, || {
        let mut s = String::new();
        for e in p.candidates {
            s.push_str(&format!(
                "{} {} ({})\n",
                if execute { "deleted" } else { "would delete" },
                e.id,
                e.created_at.format("%Y-%m-%d")
            ));
        }
        s.push_str(&format!(
            "retention: keep newest {}, max age {} days; {} candidate(s), {} kept",
            p.retention.keep_count,
            p.retention.max_age_days,
            p.candidates.len(),
            p.kept
        ));
        if !execute && !p.candidates.is_empty() {
            s.push_str("\nnothing deleted: re-run with --yes to delete permanently");
        }
        s
    })?;
    Ok(if !execute && !plan.is_empty() { 3 } else { 0 })
}
