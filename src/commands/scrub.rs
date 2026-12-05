use crate::policy::Selected;
use crate::scrub::engine::{failed_result, scrub_one, Outcome, ScrubOpts, ScrubResult};
use crate::util::config::AppConfig;
use crate::util::output::OutputOpts;
use crate::util::walk::Target;
use crate::util::xdg::XdgPaths;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct ScrubRequest<'a> {
    pub targets: &'a [Target],
    pub policy: &'a Selected,
    pub in_place: bool,
    pub output: Option<&'a Path>,
    pub output_dir: Option<&'a Path>,
    pub overwrite: bool,
    pub backup: bool,
    pub dry_run: bool,
}

#[derive(Serialize, Default)]
struct Summary {
    cleaned: usize,
    partially_cleaned: usize,
    unchanged: usize,
    unsupported: usize,
    failed: usize,
    cancelled: usize,
    planned: usize,
}

#[derive(Serialize)]
struct Report<'a> {
    schema_version: u32,
    tool: &'static str,
    version: &'static str,
    dry_run: bool,
    policy: &'a Selected,
    output_dir: Option<String>,
    summary: Summary,
    results: &'a [ScrubResult],
}

/// Destination inside `--output-dir`, mirroring the sub-directory a file was
/// found in when recursing (so `a/x.jpg` and `a/sub/x.jpg` do not collide).
/// Created directories must not be symlinks.
fn output_in_dir(dir: &Path, t: &Target, suffix: &str, dry_run: bool) -> Result<PathBuf> {
    let mut d = dir.to_path_buf();
    for c in t.rel_dir.components() {
        let std::path::Component::Normal(c) = c else {
            bail!("unexpected path component in {}", t.rel_dir.display());
        };
        d.push(c);
        if dry_run {
            continue;
        }
        match std::fs::symlink_metadata(&d) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => bail!(
                "{} exists and is not a directory (symlinks are not followed)",
                d.display()
            ),
            Err(_) => std::fs::create_dir(&d).with_context(|| format!("create {}", d.display()))?,
        }
    }
    let name = t.path.file_name().map(PathBuf::from).unwrap_or_default();
    let stem = name.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    Ok(d.join(match name.extension().and_then(|e| e.to_str()) {
        Some(e) => format!("{stem}{suffix}.{e}"),
        None => format!("{stem}{suffix}"),
    }))
}

pub fn exit_code(results: &[ScrubResult]) -> i32 {
    let has = |o: Outcome| results.iter().any(|r| r.outcome == Some(o));
    if has(Outcome::Cancelled) {
        130
    } else if has(Outcome::Failed) {
        1
    } else if has(Outcome::PartiallyCleaned) {
        3
    } else if has(Outcome::Unsupported) {
        4
    } else {
        0
    }
}

pub fn run(
    out: &OutputOpts,
    cfg: &AppConfig,
    paths: &XdgPaths,
    req: &ScrubRequest<'_>,
) -> Result<i32> {
    let files = req.targets;
    if req.output.is_some() && files.len() != 1 {
        bail!("--output needs exactly one input file (use --output-dir for several)");
    }
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let c = cancel.clone();
        // Finish the current file's atomic step, then stop.
        let _ = ctrlc::set_handler(move || c.store(true, Ordering::SeqCst));
    }
    if let Some(d) = req.output_dir {
        if let Ok(m) = std::fs::symlink_metadata(d) {
            if !m.is_dir() {
                bail!("--output-dir {} is not a directory", d.display());
            }
        } else if !req.dry_run {
            std::fs::create_dir_all(d)
                .with_context(|| format!("create output directory {}", d.display()))?;
        }
    }
    let policy = req.policy.policy();
    let mut results = Vec::with_capacity(files.len());
    for (i, t) in files.iter().enumerate() {
        let f = &t.path;
        let dest: Result<Option<PathBuf>> = match (req.output, req.output_dir) {
            (Some(o), _) => Ok(Some(o.to_path_buf())),
            (None, Some(d)) => output_in_dir(d, t, &cfg.default_suffix, req.dry_run).map(Some),
            _ => Ok(None),
        };
        let opts = ScrubOpts {
            dry_run: req.dry_run,
            in_place: req.in_place,
            output: dest.as_ref().ok().and_then(|d| d.as_deref()),
            suffix: &cfg.default_suffix,
            overwrite: req.overwrite,
            backup: req.backup,
            backup_dir: &paths.backup_dir,
            policy,
            allow_external: cfg.allow_external(),
            max_bytes: cfg.max_bytes(),
            cancel: &cancel,
        };
        let r = match &dest {
            Ok(_) => scrub_one(f, &opts),
            Err(e) => failed_result(f, &opts, format!("{e:#}")),
        };
        let status = match r.outcome {
            Some(o) => serde_json::to_value(o)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default(),
            None => "planned".into(),
        };
        out.progress("scrub", i + 1, files.len(), &r.source, &status);
        out.print_verbose(&format!(
            "[{}/{}] {} -> {status}",
            i + 1,
            files.len(),
            f.display()
        ));
        results.push(r);
    }

    let mut summary = Summary::default();
    for r in &results {
        match r.outcome {
            Some(Outcome::Cleaned) => summary.cleaned += 1,
            Some(Outcome::PartiallyCleaned) => summary.partially_cleaned += 1,
            Some(Outcome::Unchanged) => summary.unchanged += 1,
            Some(Outcome::Unsupported) => summary.unsupported += 1,
            Some(Outcome::Failed) => summary.failed += 1,
            Some(Outcome::Cancelled) => summary.cancelled += 1,
            None => summary.planned += 1,
        }
    }
    let code = exit_code(&results);
    let report = Report {
        schema_version: 1,
        tool: "metaclean",
        version: env!("CARGO_PKG_VERSION"),
        dry_run: req.dry_run,
        policy: req.policy,
        output_dir: req.output_dir.map(|d| d.display().to_string()),
        summary,
        results: &results,
    };
    out.emit_or_human(&report, || render(&report))?;
    Ok(code)
}

fn render(rep: &Report<'_>) -> String {
    let mut s = format!("policy: {}\n", rep.policy.name);
    for r in rep.results {
        let label = match r.outcome {
            Some(Outcome::Cleaned) => "cleaned",
            Some(Outcome::PartiallyCleaned) => "PARTIALLY cleaned",
            Some(Outcome::Unchanged) => "unchanged",
            Some(Outcome::Unsupported) => "unsupported",
            Some(Outcome::Failed) => "FAILED",
            Some(Outcome::Cancelled) => "cancelled",
            None => "would clean",
        };
        s.push_str(&format!("{label}: {} [{}]\n", r.source, r.kind));
        if let Some(o) = &r.output {
            s.push_str(&format!("  output: {o}\n"));
        }
        if let Some(b) = &r.backup {
            s.push_str(&format!("  backup: {b}\n"));
        }
        if let Some(e) = &r.error {
            s.push_str(&format!("  error: {e}\n"));
        }
        for a in &r.actions {
            s.push_str(&format!("  - {a}\n"));
        }
        let label = if r.outcome.is_none() {
            "would remove"
        } else {
            "still present"
        };
        for f in &r.remaining {
            s.push_str(&format!(
                "  {label}: [{}] {} = {}\n",
                f.category, f.key, f.value
            ));
        }
        for f in &r.kept {
            s.push_str(&format!("  kept: [{}] {}\n", f.category, f.key));
        }
        if !r.categories.is_empty() && r.outcome.is_some() {
            s.push_str("  category          before  after  policy\n");
            for c in &r.categories {
                s.push_str(&format!(
                    "  {:<16} {:>7} {:>6}  {}\n",
                    c.category,
                    c.before,
                    c.after.map(|a| a.to_string()).unwrap_or_else(|| "-".into()),
                    c.disposition
                ));
            }
        }
        for t in &r.thumbnails {
            s.push_str(&format!("  thumbnail found: {}\n", t.location));
        }
        let v = &r.verification;
        if v.rescanned {
            let mut parts = vec![v.method.replace('_', " ")];
            if let Some(i) = &v.integrity {
                parts.push(format!(
                    "{} {}",
                    i.check.replace('_', " "),
                    if i.passed { "ok" } else { "FAILED" }
                ));
            }
            if let Some(c) = &v.content {
                parts.push(format!(
                    "{}: {}",
                    c.method.replace('_', " "),
                    serde_json::to_value(c.result)
                        .ok()
                        .and_then(|x| x.as_str().map(String::from))
                        .unwrap_or_default()
                ));
            }
            s.push_str(&format!("  verified: {}\n", parts.join(", ")));
        }
        if let Some(id) = &r.backup_id {
            s.push_str(&format!("  restore with: metaclean backups restore {id}\n"));
        }
    }
    let m = &rep.summary;
    s.push_str(&format!(
        "\n{} cleaned, {} partially cleaned, {} unchanged, {} unsupported, {} failed, {} cancelled{}",
        m.cleaned,
        m.partially_cleaned,
        m.unchanged,
        m.unsupported,
        m.failed,
        m.cancelled,
        if m.planned > 0 { format!(", {} planned (dry-run)", m.planned) } else { String::new() }
    ));
    s
}
