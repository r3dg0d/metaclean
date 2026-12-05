//! `diff`: before/after comparison of an original and a cleaned file.

use crate::formats::content::{self, ContentCheck, ContentResult, MediaInfo};
use crate::formats::{MetaField, Thumbnail};
use crate::policy::Selected;
use crate::scrub::engine::{inspect, summarize, CategorySummary, Inspected};
use crate::util::config::AppConfig;
use crate::util::output::OutputOpts;
use anyhow::{Context, Result};
use serde::Serialize;
use std::path::Path;

#[derive(Serialize)]
struct Side {
    path: String,
    kind: String,
    tool: String,
    size: u64,
    sha256: String,
    media: MediaInfo,
    fields: usize,
    thumbnails: Vec<Thumbnail>,
}

#[derive(Serialize)]
struct Diff<'a> {
    schema_version: u32,
    tool: &'static str,
    version: &'static str,
    policy: &'a Selected,
    original: Side,
    cleaned: Side,
    same_kind: bool,
    identical_files: bool,
    categories: Vec<CategorySummary>,
    /// In the original, not in the cleaned file.
    removed: Vec<MetaField>,
    /// In the cleaned file, not in the original (unexpected).
    added: Vec<MetaField>,
    /// In both.
    unchanged: Vec<MetaField>,
    /// Removable fields still present in the cleaned file under the policy.
    remaining_removable: usize,
    content: ContentCheck,
}

fn side(path: &Path, i: &Inspected) -> Side {
    Side {
        path: path.display().to_string(),
        kind: i.kind.as_str().into(),
        tool: i.tool.clone(),
        size: i.size,
        sha256: i.sha256.clone(),
        media: i.media.clone(),
        fields: i.fields.len(),
        thumbnails: i.thumbnails.clone(),
    }
}

pub fn run(
    out: &OutputOpts,
    cfg: &AppConfig,
    sel: &Selected,
    original: &Path,
    cleaned: &Path,
) -> Result<i32> {
    let a = inspect(original, cfg.allow_external(), cfg.max_bytes())
        .with_context(|| format!("inspect {}", original.display()))?;
    let b = inspect(cleaned, cfg.allow_external(), cfg.max_bytes())
        .with_context(|| format!("inspect {}", cleaned.display()))?;
    let policy = sel.policy();
    let removed: Vec<MetaField> = a
        .fields
        .iter()
        .filter(|f| !b.fields.contains(f))
        .cloned()
        .collect();
    let added: Vec<MetaField> = b
        .fields
        .iter()
        .filter(|f| !a.fields.contains(f))
        .cloned()
        .collect();
    let unchanged: Vec<MetaField> = a
        .fields
        .iter()
        .filter(|f| b.fields.contains(f))
        .cloned()
        .collect();
    let same_kind = a.kind == b.kind;
    let content = if same_kind {
        content::compare(a.kind, &a.data, &b.data)
    } else {
        ContentCheck {
            method: "none",
            result: ContentResult::NotChecked,
            detail: format!(
                "file types differ ({} vs {})",
                a.kind.as_str(),
                b.kind.as_str()
            ),
        }
    };
    let remaining_removable = b.fields.iter().filter(|f| !policy.permits(f)).count();
    let d = Diff {
        schema_version: 1,
        tool: "metaclean",
        version: env!("CARGO_PKG_VERSION"),
        policy: sel,
        categories: summarize(&policy, &a.fields, Some(&b.fields)),
        original: side(original, &a),
        cleaned: side(cleaned, &b),
        same_kind,
        identical_files: a.sha256 == b.sha256,
        removed,
        added,
        unchanged,
        remaining_removable,
        content,
    };
    let code = if !same_kind || d.content.result == ContentResult::Differs {
        3
    } else {
        0
    };
    out.emit_or_human(&d, || {
        let mut s = format!(
            "original: {} [{}, {} bytes]\ncleaned:  {} [{}, {} bytes]\n\n",
            d.original.path,
            d.original.kind,
            d.original.size,
            d.cleaned.path,
            d.cleaned.kind,
            d.cleaned.size
        );
        s.push_str(&format!(
            "{:<16} {:>7} {:>7}  {}\n",
            "category", "before", "after", "policy"
        ));
        for c in &d.categories {
            s.push_str(&format!(
                "{:<16} {:>7} {:>7}  {}\n",
                c.category,
                c.before,
                c.after.unwrap_or(0),
                c.disposition
            ));
        }
        for f in &d.removed {
            s.push_str(&format!("  - [{}] {}\n", f.category, f.key));
        }
        for f in &d.added {
            s.push_str(&format!(
                "  + [{}] {} (new in cleaned file)\n",
                f.category, f.key
            ));
        }
        s.push_str(&format!(
            "\nthumbnails: {} -> {}\nremovable fields left: {}\ncontent check ({}): {:?} — {}",
            d.original.thumbnails.len(),
            d.cleaned.thumbnails.len(),
            d.remaining_removable,
            d.content.method,
            d.content.result,
            d.content.detail
        ));
        s
    })?;
    Ok(code)
}
