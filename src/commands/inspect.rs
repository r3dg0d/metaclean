use crate::scrub::engine::inspect;
use crate::util::config::AppConfig;
use crate::util::output::OutputOpts;
use anyhow::Result;
use serde::Serialize;
use std::path::Path;

#[derive(Serialize)]
struct Inspection {
    schema_version: u32,
    path: String,
    kind: String,
    tool: String,
    fields: Vec<crate::formats::MetaField>,
}

pub fn run(out: &OutputOpts, cfg: &AppConfig, path: &Path) -> Result<i32> {
    let (kind, tool, fields) = inspect(path, cfg.allow_external(), cfg.max_bytes())?;
    let insp = Inspection {
        schema_version: 1,
        path: path.display().to_string(),
        kind: kind.as_str().into(),
        tool,
        fields,
    };
    out.emit_or_human(&insp, || {
        let mut s = format!(
            "File: {}\nKind: {}\nTool: {}\n\n",
            insp.path, insp.kind, insp.tool
        );
        if insp.fields.is_empty() {
            s.push_str("(no metadata found)\n");
        }
        for f in &insp.fields {
            s.push_str(&format!("[{}] {}: {}\n", f.category, f.key, f.value));
        }
        s
    })?;
    Ok(0)
}
