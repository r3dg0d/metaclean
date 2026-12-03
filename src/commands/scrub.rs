use crate::formats::Policy;
use crate::scrub::engine::{scrub_one, Outcome, ScrubOpts, ScrubResult};
use crate::util::config::AppConfig;
use crate::util::output::OutputOpts;
use crate::util::xdg::XdgPaths;
use anyhow::{bail, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use walkdir::WalkDir;

pub struct ScrubRequest<'a> {
    pub targets: &'a [PathBuf],
    pub recursive: bool,
    pub in_place: bool,
    pub output: Option<&'a Path>,
    pub output_dir: Option<&'a Path>,
    pub overwrite: bool,
    pub backup: bool,
    pub strip_color_profile: bool,
    pub strip_orientation: bool,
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
    summary: Summary,
    results: &'a [ScrubResult],
}

fn is_own_artifact(p: &Path, suffix: &str) -> bool {
    let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    n.starts_with(".metaclean-") || n.contains(&format!("{suffix}."))
}

/// Expand targets into a deterministic file list without following symlinks
/// or crossing into other file systems.
fn collect(req: &ScrubRequest<'_>, suffix: &str) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for t in req.targets {
        let meta =
            std::fs::symlink_metadata(t).map_err(|e| anyhow::anyhow!("{}: {e}", t.display()))?;
        if meta.is_dir() {
            if !req.recursive {
                bail!("{} is a directory (use --recursive)", t.display());
            }
            let mut found: Vec<PathBuf> = WalkDir::new(t)
                .follow_links(false)
                .same_file_system(true)
                .into_iter()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_file())
                .map(|e| e.into_path())
                .filter(|p| !is_own_artifact(p, suffix))
                .collect();
            found.sort();
            files.extend(found);
        } else {
            files.push(t.clone());
        }
    }
    if req.output.is_some() && files.len() != 1 {
        bail!("--output needs exactly one input file (use --output-dir for several)");
    }
    Ok(files)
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
    let files = collect(req, &cfg.default_suffix)?;
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let c = cancel.clone();
        // Finish the current file's atomic step, then stop.
        let _ = ctrlc::set_handler(move || c.store(true, Ordering::SeqCst));
    }
    if let Some(d) = req.output_dir {
        if !req.dry_run {
            std::fs::create_dir_all(d)?;
        }
    }
    let policy = Policy {
        keep_color_profile: cfg.keep_color_profile && !req.strip_color_profile,
        keep_orientation: cfg.keep_orientation && !req.strip_orientation,
    };
    let mut results = Vec::with_capacity(files.len());
    for (i, f) in files.iter().enumerate() {
        let dir_out;
        let output = match (req.output, req.output_dir) {
            (Some(o), _) => Some(o),
            (None, Some(d)) => {
                let name = f.file_name().map(PathBuf::from).unwrap_or_default();
                let stem = name.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
                dir_out = d.join(match name.extension().and_then(|e| e.to_str()) {
                    Some(e) => format!("{stem}{}.{e}", cfg.default_suffix),
                    None => format!("{stem}{}", cfg.default_suffix),
                });
                Some(dir_out.as_path())
            }
            _ => None,
        };
        let r = scrub_one(
            f,
            &ScrubOpts {
                dry_run: req.dry_run,
                in_place: req.in_place,
                output,
                suffix: &cfg.default_suffix,
                overwrite: req.overwrite,
                backup: req.backup,
                backup_dir: &paths.backup_dir,
                policy,
                allow_external: cfg.allow_external(),
                max_bytes: cfg.max_bytes(),
                cancel: &cancel,
            },
        );
        out.print_verbose(&format!(
            "[{}/{}] {} -> {:?}",
            i + 1,
            files.len(),
            f.display(),
            r.outcome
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
        summary,
        results: &results,
    };
    out.emit_or_human(&report, || render(&report))?;
    Ok(code)
}

fn render(rep: &Report<'_>) -> String {
    let mut s = String::new();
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
