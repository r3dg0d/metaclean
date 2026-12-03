//! Named removal policies.
//!
//! A policy decides which *keepable* categories survive a scrub. Everything
//! else that metaclean can remove is always removed: the strippers work at the
//! format level and only two categories can be kept losslessly and safely
//! (colour profiles and JPEG orientation). Document content (`content`
//! category) is never removed by any policy.

use crate::formats::Policy;
use crate::util::config::AppConfig;
use anyhow::{bail, Result};
use serde::Serialize;

/// A category a policy can choose to keep.
#[derive(Debug, Clone, Serialize)]
pub struct Toggle {
    pub key: &'static str,
    pub category: &'static str,
    pub description: &'static str,
    pub formats: &'static [&'static str],
}

pub const TOGGLES: &[Toggle] = &[
    Toggle {
        key: "keep_color_profile",
        category: "color_profile",
        description: "Keep embedded colour profiles (ICC, sRGB/gAMA/cHRM…) so colours render as intended",
        formats: &["jpeg", "png", "webp", "gif"],
    },
    Toggle {
        key: "keep_orientation",
        category: "orientation",
        description: "Keep the EXIF orientation (as a one-tag EXIF block) so photos are not displayed rotated",
        formats: &["jpeg"],
    },
];

#[derive(Debug, Clone, Serialize)]
pub struct PolicyDef {
    pub name: String,
    pub description: String,
    /// `builtin` or `config`.
    pub source: &'static str,
    pub keep_color_profile: bool,
    pub keep_orientation: bool,
}

impl PolicyDef {
    pub fn policy(&self) -> Policy {
        Policy {
            keep_color_profile: self.keep_color_profile,
            keep_orientation: self.keep_orientation,
        }
    }
}

const BUILTIN: &[(&str, &str, bool, bool)] = &[
    (
        "share-online",
        "Remove all identifying metadata; keep colour profile and orientation so the file still looks right (default)",
        true,
        true,
    ),
    (
        "keep-color",
        "Remove all identifying metadata and orientation; keep only the colour profile",
        true,
        false,
    ),
    (
        "strict",
        "Remove everything removable, including colour profiles and orientation (colours or rotation may change)",
        false,
        false,
    ),
];

pub fn is_builtin(name: &str) -> bool {
    BUILTIN.iter().any(|b| b.0 == name)
}

pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        bail!("policy name {name:?} must be 1-64 characters of a-z, 0-9, '-' or '_'");
    }
    Ok(())
}

/// All policies: built-ins first, then config-defined ones (sorted).
pub fn all(cfg: &AppConfig) -> Vec<PolicyDef> {
    let mut v: Vec<PolicyDef> = BUILTIN
        .iter()
        .map(|(n, d, c, o)| PolicyDef {
            name: (*n).into(),
            description: (*d).into(),
            source: "builtin",
            keep_color_profile: *c,
            keep_orientation: *o,
        })
        .collect();
    v.extend(cfg.policies.iter().map(|(n, p)| PolicyDef {
        name: n.clone(),
        description: p.description.clone(),
        source: "config",
        keep_color_profile: p.keep_color_profile,
        keep_orientation: p.keep_orientation,
    }));
    v
}

/// The policy actually applied to a run, after config and CLI overrides.
#[derive(Debug, Clone, Serialize)]
pub struct Selected {
    pub name: String,
    pub keep_color_profile: bool,
    pub keep_orientation: bool,
    /// Overrides that made the named policy stricter (legacy config keys,
    /// `--strip-color-profile`, `--strip-orientation`).
    pub overrides: Vec<String>,
}

impl Selected {
    pub fn policy(&self) -> Policy {
        Policy {
            keep_color_profile: self.keep_color_profile,
            keep_orientation: self.keep_orientation,
        }
    }
}

/// Resolve `--policy` (or the config default) and apply overrides. Overrides
/// can only remove more, never keep more.
pub fn select(
    cfg: &AppConfig,
    name: Option<&str>,
    strip_color_profile: bool,
    strip_orientation: bool,
) -> Result<Selected> {
    let want = name.unwrap_or(&cfg.policy);
    let defs = all(cfg);
    let Some(def) = defs.iter().find(|d| d.name == want) else {
        bail!(
            "unknown policy {want:?} (available: {})",
            defs.iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    };
    let mut s = Selected {
        name: def.name.clone(),
        keep_color_profile: def.keep_color_profile,
        keep_orientation: def.keep_orientation,
        overrides: vec![],
    };
    if s.keep_color_profile && !cfg.keep_color_profile {
        s.keep_color_profile = false;
        s.overrides
            .push("config keep_color_profile = false".into());
    }
    if s.keep_orientation && !cfg.keep_orientation {
        s.keep_orientation = false;
        s.overrides.push("config keep_orientation = false".into());
    }
    if s.keep_color_profile && strip_color_profile {
        s.keep_color_profile = false;
        s.overrides.push("--strip-color-profile".into());
    }
    if s.keep_orientation && strip_orientation {
        s.keep_orientation = false;
        s.overrides.push("--strip-orientation".into());
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::config::PolicyConfig;

    #[test]
    fn builtins_and_overrides() {
        let cfg = AppConfig::default();
        let s = select(&cfg, None, false, false).unwrap();
        assert_eq!(s.name, "share-online");
        assert_eq!(s.policy(), Policy::default());
        assert_eq!(select(&cfg, Some("strict"), false, false).unwrap().policy(), Policy::strict());
        let k = select(&cfg, Some("keep-color"), false, false).unwrap();
        assert!(k.keep_color_profile && !k.keep_orientation);
        let o = select(&cfg, None, true, false).unwrap();
        assert!(!o.keep_color_profile && o.keep_orientation);
        assert_eq!(o.overrides, vec!["--strip-color-profile"]);
        assert!(select(&cfg, Some("nope"), false, false).is_err());
    }

    #[test]
    fn config_policies_and_legacy_keys_only_make_it_stricter() {
        let mut cfg = AppConfig::default();
        cfg.keep_orientation = false;
        cfg.policies.insert(
            "photos".into(),
            PolicyConfig {
                description: "d".into(),
                keep_color_profile: true,
                keep_orientation: true,
            },
        );
        let s = select(&cfg, Some("photos"), false, false).unwrap();
        assert!(s.keep_color_profile && !s.keep_orientation);
        assert_eq!(all(&cfg).len(), 4);
        assert!(validate_name("Bad").is_err());
        assert!(validate_name("ok-1_x").is_ok());
    }
}
