use anyhow::{Context, Result};
use directories::ProjectDirs;
use std::path::PathBuf;

#[allow(dead_code)]
pub struct XdgPaths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub state_dir: PathBuf,
    pub data_dir: PathBuf,
    pub backup_dir: PathBuf,
}

impl XdgPaths {
    pub fn new() -> Result<Self> {
        let dirs = ProjectDirs::from("dev", "r3dg0d", "metaclean")
            .context("unable to resolve XDG directories")?;
        let cache_dir = dirs.cache_dir().to_path_buf();
        // Backups hold users' original files: data, not cache.
        let backup_dir = dirs.data_dir().join("backups");
        Ok(Self {
            config_dir: dirs.config_dir().to_path_buf(),
            cache_dir,
            state_dir: dirs
                .state_dir()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| dirs.data_dir().join("state")),
            data_dir: dirs.data_dir().to_path_buf(),
            backup_dir,
        })
    }

    pub fn default_config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
}
