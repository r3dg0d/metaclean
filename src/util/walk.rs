//! Expand command-line targets into a deterministic file list.

use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub struct Target {
    pub path: PathBuf,
    /// Directory of the file relative to the directory argument it was found
    /// under (empty for files named directly).
    pub rel_dir: PathBuf,
}

/// metaclean's own outputs and temp files, skipped when recursing.
pub fn is_own_artifact(p: &Path, suffix: &str) -> bool {
    let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    n.starts_with(".metaclean-") || n.contains(&format!("{suffix}."))
}

/// Symlinks are never followed and recursion stays on one file system.
pub fn collect(targets: &[PathBuf], recursive: bool, suffix: &str) -> Result<Vec<Target>> {
    let mut files = Vec::new();
    for t in targets {
        let meta =
            std::fs::symlink_metadata(t).map_err(|e| anyhow::anyhow!("{}: {e}", t.display()))?;
        if meta.is_dir() {
            if !recursive {
                bail!("{} is a directory (use --recursive)", t.display());
            }
            let mut found: Vec<Target> = WalkDir::new(t)
                .follow_links(false)
                .same_file_system(true)
                .into_iter()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_file())
                .map(|e| e.into_path())
                .filter(|p| !is_own_artifact(p, suffix))
                .map(|p| Target {
                    rel_dir: p
                        .parent()
                        .and_then(|d| d.strip_prefix(t).ok())
                        .map(Path::to_path_buf)
                        .unwrap_or_default(),
                    path: p,
                })
                .collect();
            found.sort_by(|a, b| a.path.cmp(&b.path));
            files.extend(found);
        } else {
            files.push(Target {
                path: t.clone(),
                rel_dir: PathBuf::new(),
            });
        }
    }
    Ok(files)
}
