use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// A user-defined removal policy (`[policy.NAME]` section). Every toggle
/// defaults to `false` (remove), so a typo can only make cleaning stricter.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PolicyConfig {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub keep_color_profile: bool,
    #[serde(default)]
    pub keep_orientation: bool,
}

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
    /// Name of the removal policy used when `--policy` is not given.
    #[serde(default = "default_policy")]
    pub policy: String,
    /// User-defined policies.
    #[serde(default)]
    pub policies: BTreeMap<String, PolicyConfig>,
    /// `backups prune` keeps at most this many backups (newest first).
    #[serde(default = "keep_count")]
    pub backup_keep_count: usize,
    /// `backups prune` removes backups older than this many days.
    #[serde(default = "max_age")]
    pub backup_max_age_days: u64,
}

fn default_policy() -> String {
    "share-online".into()
}

fn keep_count() -> usize {
    50
}

fn max_age() -> u64 {
    90
}

fn flag(k: &str, v: &str) -> Result<bool> {
    match v {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => anyhow::bail!("{k} must be true or false, got {v:?}"),
    }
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
            policy: default_policy(),
            policies: BTreeMap::new(),
            backup_keep_count: keep_count(),
            backup_max_age_days: max_age(),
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
        let mut section: Option<String> = None;
        for (n, line) in raw.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(h) = line.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
                let h = h.trim();
                let name = h
                    .strip_prefix("policy.")
                    .or_else(|| h.strip_prefix("policies."))
                    .with_context(|| {
                        format!(
                            "{}:{}: unknown section [{h}] (expected [policy.NAME])",
                            path.display(),
                            n + 1
                        )
                    })?
                    .trim_matches('"')
                    .to_string();
                cfg.policies.entry(name.clone()).or_default();
                section = Some(name);
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim().trim_matches('"').trim_matches('\'');
            if let Some(name) = &section {
                let p = cfg.policies.get_mut(name).expect("section inserted");
                match k {
                    "description" => p.description = v.to_string(),
                    "keep_color_profile" => p.keep_color_profile = flag(k, v)?,
                    "keep_orientation" => p.keep_orientation = flag(k, v)?,
                    _ => anyhow::bail!(
                        "{}:{}: unknown key {k:?} in [policy.{name}] (allowed: description, keep_color_profile, keep_orientation)",
                        path.display(),
                        n + 1
                    ),
                }
                continue;
            }
            match k {
                "prefer_exiftool" => cfg.prefer_exiftool = v == "true" || v == "1",
                "prefer_mat2" => cfg.prefer_mat2 = v == "true" || v == "1",
                "default_suffix" => cfg.default_suffix = v.to_string(),
                "keep_color_profile" => cfg.keep_color_profile = v == "true" || v == "1",
                "keep_orientation" => cfg.keep_orientation = v == "true" || v == "1",
                "policy" => cfg.policy = v.to_string(),
                "backup_keep_count" => {
                    cfg.backup_keep_count = v
                        .parse()
                        .with_context(|| format!("backup_keep_count must be a number, got {v:?}"))?
                }
                "backup_max_age_days" => {
                    cfg.backup_max_age_days = v.parse().with_context(|| {
                        format!("backup_max_age_days must be a number, got {v:?}")
                    })?
                }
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
        for name in self.policies.keys() {
            crate::policy::validate_name(name)?;
            if crate::policy::is_builtin(name) {
                anyhow::bail!("policy {name:?} is built in and cannot be redefined");
            }
        }
        if !crate::policy::is_builtin(&self.policy) && !self.policies.contains_key(&self.policy) {
            anyhow::bail!("default policy {:?} is not defined", self.policy);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn load_str(s: &str) -> Result<AppConfig> {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        fs::write(&p, s).unwrap();
        AppConfig::load(Some(&p))
    }

    #[test]
    fn parses_policies_and_retention() {
        let c = load_str(
            "policy = \"mine\"\nbackup_keep_count = 3\nbackup_max_age_days = 7\n\n[policy.mine]\ndescription = \"x\"\nkeep_orientation = true\n",
        )
        .unwrap();
        assert_eq!(c.policy, "mine");
        assert_eq!(c.backup_keep_count, 3);
        assert_eq!(c.backup_max_age_days, 7);
        let p = &c.policies["mine"];
        assert!(p.keep_orientation && !p.keep_color_profile);
    }

    #[test]
    fn rejects_bad_policy_config() {
        assert!(load_str("[policy.x]\nkeep_colour = true\n").is_err());
        assert!(load_str("[policy.strict]\n").is_err());
        assert!(load_str("[policy.Bad Name]\n").is_err());
        assert!(load_str("policy = \"nope\"\n").is_err());
        assert!(load_str("[other]\n").is_err());
        assert!(load_str("[policy.x]\nkeep_orientation = yes\n").is_err());
    }

    #[test]
    fn legacy_file_still_loads() {
        let c =
            load_str("prefer_mat2 = false\nkeep_orientation = false\nunknown_key = 1\n").unwrap();
        assert!(!c.prefer_mat2 && !c.keep_orientation);
        assert_eq!(c.policy, "share-online");
    }
}
