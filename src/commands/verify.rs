use crate::formats::Policy;
use crate::scrub::engine::inspect;
use crate::util::config::AppConfig;
use crate::util::output::OutputOpts;
use anyhow::Result;
use serde::Serialize;
use std::path::Path;

#[derive(Serialize)]
struct VerifyReport {
    schema_version: u32,
    path: String,
    kind: String,
    tool: String,
    clean: bool,
    remaining: Vec<crate::formats::MetaField>,
    kept: Vec<crate::formats::MetaField>,
}

/// Exit 0 if no removable metadata remains, 3 otherwise.
pub fn run(out: &OutputOpts, cfg: &AppConfig, path: &Path) -> Result<i32> {
    let (kind, tool, fields) = inspect(path, cfg.allow_external(), cfg.max_bytes())?;
    let policy = Policy {
        keep_color_profile: cfg.keep_color_profile,
        keep_orientation: cfg.keep_orientation,
    };
    let (kept, remaining): (Vec<_>, Vec<_>) = fields.into_iter().partition(|f| policy.permits(f));
    let rep = VerifyReport {
        schema_version: 1,
        path: path.display().to_string(),
        kind: kind.as_str().into(),
        tool,
        clean: remaining.is_empty(),
        remaining,
        kept,
    };
    out.emit_or_human(&rep, || {
        let mut s = format!(
            "verify: {} [{}] — {}\n",
            rep.path,
            rep.kind,
            if rep.clean {
                "no removable metadata found"
            } else {
                "removable metadata present"
            }
        );
        for f in &rep.remaining {
            s.push_str(&format!(
                "  remaining: [{}] {} = {}\n",
                f.category, f.key, f.value
            ));
        }
        for f in &rep.kept {
            s.push_str(&format!("  kept/content: [{}] {}\n", f.category, f.key));
        }
        s
    })?;
    Ok(if rep.clean { 0 } else { 3 })
}
