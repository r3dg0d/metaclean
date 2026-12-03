use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// Allow exiftool for inspecting/cleaning formats without a built-in cleaner.
    pub prefer_exiftool: bool,
    /// Allow mat2 for cleaning formats without a built-in cleaner.
    pub prefer_mat2: bool,
    pub default_suffix: String,
    #[serde(default = "yes")]
    pub keep_color_profile: bool,
    #[serde(default = "yes")]
    pub keep_orientation: bool,
    /// Largest file processed, in MiB.
    #[serde(default = "max_size")]
    pub max_size_mb: u64,
}

fn yes() -> bool {
    true
}

fn max_size() -> u64 {
    1024
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            prefer_exiftool: true,
            prefer_mat2: true,
            default_suffix: ".cleaned".into(),
            keep_color_profile: true,
            keep_orientation: true,
            max_size_mb: max_size(),
        }
    }
}

impl AppConfig {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let Some(path) = path else {
            return Ok(Self::default());
        };
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        if raw.trim_start().starts_with('{') {
            let cfg: Self = serde_json::from_str(&raw)?;
            cfg.validate()?;
            return Ok(cfg);
        }
        let mut cfg = Self::default();
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim().trim_matches('"').trim_matches('\'');
            match k {
                "prefer_exiftool" => cfg.prefer_exiftool = v == "true" || v == "1",
                "prefer_mat2" => cfg.prefer_mat2 = v == "true" || v == "1",
                "default_suffix" => cfg.default_suffix = v.to_string(),
                "keep_color_profile" => cfg.keep_color_profile = v == "true" || v == "1",
                "keep_orientation" => cfg.keep_orientation = v == "true" || v == "1",
                "max_size_mb" => {
                    cfg.max_size_mb = v
                        .parse()
                        .with_context(|| format!("max_size_mb must be a number, got {v:?}"))?
                }
                _ => {}
            }
        }
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<()> {
        let s = &self.default_suffix;
        if s.is_empty() || s.contains('/') || s.contains('\0') || s.contains("..") {
            anyhow::bail!(
                "default_suffix {s:?} must be non-empty and must not contain '/', NUL or '..'"
            );
        }
        if self.max_size_mb == 0 {
            anyhow::bail!("max_size_mb must be at least 1");
        }
        Ok(())
    }

    pub fn allow_external(&self) -> bool {
        self.prefer_exiftool || self.prefer_mat2
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_size_mb.saturating_mul(1 << 20)
    }
}
