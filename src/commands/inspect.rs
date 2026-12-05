//! `inspect`: read-only batch inspection (schema_version 2).

use crate::formats::content::MediaInfo;
use crate::formats::{MetaField, Thumbnail};
use crate::policy::Selected;
use crate::scrub::engine::{disposition, inspect, Unsupported};
use crate::util::config::AppConfig;
use crate::util::output::OutputOpts;
use crate::util::walk::Target;
use anyhow::Result;
use serde::Serialize;

#[derive(Serialize, Clone, Debug)]
pub struct CategoryCount {
    pub category: String,
    pub disposition: &'static str,
    pub count: usize,
}

#[derive(Serialize, Default, Clone, Debug)]
pub struct Plan {
    /// Fields `scrub` would remove under the selected policy.
    pub would_remove: usize,
    /// Fields the policy keeps (colour profile, orientation).
    pub would_keep: usize,
    /// Document content that is reported but never removed.
    pub content: usize,
}

#[derive(Serialize, Clone, Debug)]
pub struct FileInspection {
    pub path: String,
    /// `inspected`, `unsupported` or `failed`.
    pub status: &'static str,
    pub error: Option<String>,
    pub kind: Option<String>,
    pub tool: Option<String>,
    pub size: Option<u64>,
    pub sha256: Option<String>,
    pub media: Option<MediaInfo>,
    pub categories: Vec<CategoryCount>,
    pub fields: Vec<MetaField>,
    pub thumbnails: Vec<Thumbnail>,
    pub plan: Option<Plan>,
}

#[derive(Serialize, Default)]
struct Summary {
    files: usize,
    inspected: usize,
    unsupported: usize,
    failed: usize,
    with_removable_metadata: usize,
    with_thumbnails: usize,
}

#[derive(Serialize)]
struct Report<'a> {
    schema_version: u32,
    tool: &'static str,
    version: &'static str,
    policy: &'a Selected,
    summary: Summary,
    files: &'a [FileInspection],
}

pub fn inspect_file(cfg: &AppConfig, sel: &Selected, path: &std::path::Path) -> FileInspection {
    let mut fi = FileInspection {
        path: path.display().to_string(),
        status: "failed",
        error: None,
        kind: None,
        tool: None,
        size: None,
        sha256: None,
        media: None,
        categories: vec![],
        fields: vec![],
        thumbnails: vec![],
        plan: None,
    };
    match inspect(path, cfg.allow_external(), cfg.max_bytes()) {
        Ok(i) => {
            let policy = sel.policy();
            let mut cats: std::collections::BTreeMap<String, usize> = Default::default();
            let mut plan = Plan::default();
            for f in &i.fields {
                *cats.entry(f.category.clone()).or_default() += 1;
                match disposition(&policy, &f.category) {
                    "content" => plan.content += 1,
                    "keep" => plan.would_keep += 1,
                    _ => plan.would_remove += 1,
                }
            }
            fi.status = "inspected";
            fi.kind = Some(i.kind.as_str().into());
            fi.tool = Some(i.tool);
            fi.size = Some(i.size);
            fi.sha256 = Some(i.sha256);
            fi.media = Some(i.media);
            fi.categories = cats
                .into_iter()
                .map(|(c, n)| CategoryCount {
                    disposition: disposition(&policy, &c),
                    category: c,
                    count: n,
                })
                .collect();
            fi.fields = i.fields;
            fi.thumbnails = i.thumbnails;
            fi.plan = Some(plan);
        }
        Err(e) => {
            if e.downcast_ref::<Unsupported>().is_some() {
                fi.status = "unsupported";
            }
            fi.error = Some(format!("{e:#}"));
        }
    }
    fi
}

pub fn run(out: &OutputOpts, cfg: &AppConfig, sel: &Selected, files: &[Target]) -> Result<i32> {
    let mut results = Vec::with_capacity(files.len());
    for (i, t) in files.iter().enumerate() {
        let fi = inspect_file(cfg, sel, &t.path);
        out.progress("inspect", i + 1, files.len(), &fi.path, fi.status);
        results.push(fi);
    }
    let mut s = Summary {
        files: results.len(),
        ..Default::default()
    };
    for r in &results {
        match r.status {
            "inspected" => s.inspected += 1,
            "unsupported" => s.unsupported += 1,
            _ => s.failed += 1,
        }
        if r.plan.as_ref().is_some_and(|p| p.would_remove > 0) {
            s.with_removable_metadata += 1;
        }
        if !r.thumbnails.is_empty() {
            s.with_thumbnails += 1;
        }
    }
    let code = if s.failed > 0 {
        1
    } else if s.unsupported > 0 {
        4
    } else {
        0
    };
    let rep = Report {
        schema_version: 2,
        tool: "metaclean",
        version: env!("CARGO_PKG_VERSION"),
        policy: sel,
        summary: s,
        files: &results,
    };
    out.emit_or_human(&rep, || render(&rep))?;
    Ok(code)
}

fn render(rep: &Report<'_>) -> String {
    let mut s = String::new();
    for f in rep.files {
        s.push_str(&format!("File: {}\n", f.path));
        if let Some(e) = &f.error {
            s.push_str(&format!("  {}: {e}\n\n", f.status));
            continue;
        }
        let m = f.media.clone().unwrap_or_default();
        let mut facts = vec![format!(
            "{} ({} bytes, via {})",
            f.kind.as_deref().unwrap_or("?"),
            f.size.unwrap_or(0),
            f.tool.as_deref().unwrap_or("?")
        )];
        if let (Some(w), Some(h)) = (m.width, m.height) {
            facts.push(format!("{w}x{h}"));
        }
        if let Some(p) = m.pages {
            facts.push(format!("{p} page(s)"));
        }
        if let Some(n) = m.frames {
            facts.push(format!("{n} frame(s)"));
        }
        s.push_str(&format!("  {}\n", facts.join(", ")));
        if f.fields.is_empty() {
            s.push_str("  (no metadata found)\n");
        }
        for fld in &f.fields {
            s.push_str(&format!(
                "  [{}] {}: {}\n",
                fld.category, fld.key, fld.value
            ));
        }
        for t in &f.thumbnails {
            let dims = match (t.width, t.height) {
                (Some(w), Some(h)) => format!(", {w}x{h}"),
                _ => String::new(),
            };
            s.push_str(&format!(
                "  thumbnail: {} ({}, {} bytes{dims})\n",
                t.location,
                t.format.as_deref().unwrap_or("unknown format"),
                t.bytes
            ));
        }
        if let Some(p) = &f.plan {
            s.push_str(&format!(
                "  policy {}: would remove {}, keep {}, content (never removed) {}\n",
                rep.policy.name, p.would_remove, p.would_keep, p.content
            ));
        }
        s.push('\n');
    }
    let m = &rep.summary;
    s.push_str(&format!(
        "{} file(s): {} inspected, {} with removable metadata, {} with thumbnails, {} unsupported, {} failed",
        m.files, m.inspected, m.with_removable_metadata, m.with_thumbnails, m.unsupported, m.failed
    ));
    s
}
