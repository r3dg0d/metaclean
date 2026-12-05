//! Backups of originals replaced by `scrub --in-place`.
//!
//! Each backup is `<name>.<timestamp>.<random>.bak` (mode 0600, directory
//! 0700) with a sidecar `<id>.json` record (`schema_version` 1) holding the
//! original path, mode and SHA-256 hashes of the original and of the cleaned
//! output that replaced it. Backups made by metaclean 0.1 have no sidecar
//! ("legacy"): they can be listed, pruned and restored with `--to`.
//!
//! Restore never clobbers: it writes to a path that does not exist, or
//! replaces the original path only if the file there is byte-for-byte the
//! cleaned output metaclean wrote (verified by hash). The write is atomic
//! (O_EXCL temp + rename + directory fsync) and read back before it is
//! reported as done.

use super::engine::{fsync_dir, parent_of, read_source, stamp, temp_beside};
use crate::util::hash::sha256_hex;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const RECORD_SCHEMA: u32 = 1;
/// Largest backup restore will read (backups are capped by `max_size_mb` when
/// created; this is a safety net for hand-placed files).
const RESTORE_MAX: u64 = 16 << 30;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupRecord {
    pub schema_version: u32,
    pub original_path: String,
    pub original_sha256: String,
    pub original_size: u64,
    pub original_mode: u32,
    pub cleaned_sha256: String,
    pub created_at: DateTime<Utc>,
    pub tool_version: String,
}

fn private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let m = fs::symlink_metadata(dir)?;
    if !m.is_dir() {
        bail!("{} is not a directory", dir.display());
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Exclusive lock on the backup directory, released on drop.
fn lock(dir: &Path) -> Result<File> {
    private_dir(dir)?;
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(super::engine::O_NOFOLLOW)
        .open(dir.join(".lock"))?;
    f.lock().context("lock backup directory")?;
    Ok(f)
}

fn absolute(p: &Path) -> PathBuf {
    let name = p.file_name().map(PathBuf::from).unwrap_or_default();
    fs::canonicalize(parent_of(p))
        .map(|d| d.join(&name))
        .unwrap_or_else(|_| p.to_path_buf())
}

/// Store `data` (the original at `source`) and its record. Returns (path, id).
pub fn create(
    dir: &Path,
    source: &Path,
    data: &[u8],
    mode: u32,
    cleaned_sha256: &str,
) -> Result<(PathBuf, String)> {
    private_dir(dir)?;
    let name = source
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let mut t = tempfile::Builder::new()
        .prefix(&format!("{name}.{}.", Utc::now().format("%Y%m%dT%H%M%S")))
        .suffix(".bak")
        .rand_bytes(6)
        .tempfile_in(dir)?;
    t.write_all(data)?;
    t.as_file().sync_all()?;
    let (_, path) = t.keep().context("persist backup")?;
    let id = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("backup name")?
        .to_string();
    let rec = BackupRecord {
        schema_version: RECORD_SCHEMA,
        original_path: absolute(source).display().to_string(),
        original_sha256: sha256_hex(data),
        original_size: data.len() as u64,
        original_mode: mode,
        cleaned_sha256: cleaned_sha256.into(),
        created_at: Utc::now(),
        tool_version: env!("CARGO_PKG_VERSION").into(),
    };
    let json = serde_json::to_vec_pretty(&rec)?;
    let tmp = temp_beside(&dir.join(format!("{id}.json")), &json, 0o600)?;
    tmp.persist_noclobber(dir.join(format!("{id}.json")))
        .map_err(|e| anyhow::anyhow!("write backup record: {}", e.error))?;
    fsync_dir(dir)?;
    Ok((path, id))
}

/// Load a sidecar record, migrating or refusing by `schema_version`.
pub fn load_record(path: &Path) -> Result<Option<BackupRecord>> {
    let raw = match fs::read(path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    let v: serde_json::Value = serde_json::from_slice(&raw)
        .with_context(|| format!("{} is not valid JSON", path.display()))?;
    match v.get("schema_version").and_then(|s| s.as_u64()) {
        Some(1) => Ok(Some(serde_json::from_value(v)?)),
        Some(n) if n > RECORD_SCHEMA as u64 => bail!(
            "{} has schema_version {n}, newer than this metaclean understands ({RECORD_SCHEMA}); upgrade metaclean",
            path.display()
        ),
        other => bail!(
            "{} has an unknown schema_version {other:?}",
            path.display()
        ),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupEntry {
    pub id: String,
    pub path: String,
    pub size: u64,
    pub created_at: DateTime<Utc>,
    /// No sidecar record (made by metaclean 0.1).
    pub legacy: bool,
    pub original_path: Option<String>,
    pub original_sha256: Option<String>,
    pub cleaned_sha256: Option<String>,
    /// Problem reading the record, if any.
    pub record_error: Option<String>,
    /// With `--verify`: `ok`, `mismatch` or `unknown` (no record).
    pub integrity: Option<&'static str>,
    /// With `--verify`: what is at the original path now: `cleaned_output`
    /// (restore can replace it), `restored`, `modified`, `missing`,
    /// `not_a_regular_file` or `unknown`.
    pub original_state: Option<&'static str>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && !id.contains('/')
        && !id.contains('\0')
        && id.ends_with(".bak")
}

pub fn list(dir: &Path, verify: bool, max_bytes: u64) -> Result<Vec<BackupEntry>> {
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e).with_context(|| format!("read {}", dir.display())),
    };
    let mut out = Vec::new();
    for e in rd {
        let e = e?;
        let Some(id) = e.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !valid_id(&id) {
            continue;
        }
        let m = fs::symlink_metadata(e.path())?;
        if !m.file_type().is_file() {
            continue;
        }
        let (rec, err) = match load_record(&dir.join(format!("{id}.json"))) {
            Ok(r) => (r, None),
            Err(e) => (None, Some(format!("{e:#}"))),
        };
        let created_at = rec
            .as_ref()
            .map(|r| r.created_at)
            .or_else(|| m.modified().ok().map(DateTime::<Utc>::from))
            .unwrap_or_default();
        let mut entry = BackupEntry {
            id: id.clone(),
            path: e.path().display().to_string(),
            size: m.len(),
            created_at,
            legacy: rec.is_none() && err.is_none(),
            original_path: rec.as_ref().map(|r| r.original_path.clone()),
            original_sha256: rec.as_ref().map(|r| r.original_sha256.clone()),
            cleaned_sha256: rec.as_ref().map(|r| r.cleaned_sha256.clone()),
            record_error: err,
            integrity: None,
            original_state: None,
        };
        if verify {
            entry.integrity = Some(match (&rec, read_source(&e.path(), RESTORE_MAX)) {
                (Some(r), Ok(s)) if sha256_hex(&s.data) == r.original_sha256 => "ok",
                (Some(_), _) => "mismatch",
                (None, _) => "unknown",
            });
            entry.original_state = Some(match &rec {
                None => "unknown",
                Some(r) => original_state(Path::new(&r.original_path), r, max_bytes),
            });
        }
        out.push(entry);
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
    Ok(out)
}

fn original_state(p: &Path, r: &BackupRecord, max_bytes: u64) -> &'static str {
    match fs::symlink_metadata(p) {
        Err(_) => "missing",
        Ok(m) if !m.file_type().is_file() => "not_a_regular_file",
        Ok(_) => match read_source(p, max_bytes) {
            Ok(s) => {
                let h = sha256_hex(&s.data);
                if h == r.cleaned_sha256 {
                    "cleaned_output"
                } else if h == r.original_sha256 {
                    "restored"
                } else {
                    "modified"
                }
            }
            Err(_) => "unknown",
        },
    }
}

/// Backups that a prune with these limits would delete (oldest beyond
/// `keep_count`, or older than `max_age_days`).
pub fn prune_plan(
    entries: &[BackupEntry],
    keep_count: usize,
    max_age_days: u64,
    now: DateTime<Utc>,
) -> Vec<BackupEntry> {
    let max_age = chrono::Duration::days(max_age_days.min(365 * 1000) as i64);
    entries
        .iter()
        .enumerate()
        .filter(|(i, e)| *i >= keep_count || now - e.created_at > max_age)
        .map(|(_, e)| e.clone())
        .collect()
}

/// Delete the planned backups (and their records). Returns deleted ids.
pub fn prune(dir: &Path, plan: &[BackupEntry]) -> Result<Vec<String>> {
    let _l = lock(dir)?;
    let mut done = Vec::new();
    for e in plan {
        if !valid_id(&e.id) {
            continue;
        }
        let p = dir.join(&e.id);
        match fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_file() => {}
            _ => continue,
        }
        fs::remove_file(&p).with_context(|| format!("remove {}", p.display()))?;
        let _ = fs::remove_file(dir.join(format!("{}.json", e.id)));
        done.push(e.id.clone());
    }
    fsync_dir(dir)?;
    Ok(done)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreOutcome {
    /// Written and read back.
    Restored,
    /// The target already holds the original bytes; nothing written.
    AlreadyRestored,
    /// Refused (would clobber, integrity mismatch, missing target path).
    Refused,
    /// `--dry-run`: would restore.
    Planned,
}

#[derive(Debug, Clone, Serialize)]
pub struct RestoreReport {
    pub schema_version: u32,
    pub id: String,
    pub target: Option<String>,
    pub outcome: RestoreOutcome,
    /// True when the target replaced the cleaned output metaclean wrote.
    pub replaced_cleaned_output: bool,
    pub verified: bool,
    pub detail: String,
}

pub fn restore(
    dir: &Path,
    id: &str,
    to: Option<&Path>,
    dry_run: bool,
    max_bytes: u64,
) -> Result<RestoreReport> {
    if !valid_id(id) {
        bail!("{id:?} is not a backup id (see `metaclean backups list`)");
    }
    let _l = lock(dir)?;
    let bak = dir.join(id);
    let src = read_source(&bak, RESTORE_MAX).with_context(|| format!("backup {id}"))?;
    let rec = load_record(&dir.join(format!("{id}.json")))?;
    let mut rep = RestoreReport {
        schema_version: 1,
        id: id.into(),
        target: None,
        outcome: RestoreOutcome::Refused,
        replaced_cleaned_output: false,
        verified: false,
        detail: String::new(),
    };
    let original_hash = sha256_hex(&src.data);
    if let Some(r) = &rec {
        if r.original_sha256 != original_hash {
            rep.detail = "backup content does not match its recorded SHA-256; refusing".into();
            return Ok(rep);
        }
    }
    let target = match (to, &rec) {
        (Some(t), _) => t.to_path_buf(),
        (None, Some(r)) => PathBuf::from(&r.original_path),
        (None, None) => {
            rep.detail = "legacy backup has no record of its original path; use --to PATH".into();
            return Ok(rep);
        }
    };
    rep.target = Some(target.display().to_string());
    let mode = rec.as_ref().map(|r| r.original_mode).unwrap_or(0o600) & 0o7777;

    let mut replace = None;
    match fs::symlink_metadata(&target) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("stat {}", target.display())),
        Ok(m) if !m.file_type().is_file() => {
            rep.detail = format!(
                "{} exists and is not a regular file (symlink, directory…); refusing",
                target.display()
            );
            return Ok(rep);
        }
        Ok(_) => {
            let cur = read_source(&target, max_bytes.max(src.data.len() as u64))?;
            let h = sha256_hex(&cur.data);
            if h == original_hash {
                rep.outcome = RestoreOutcome::AlreadyRestored;
                rep.verified = true;
                rep.detail = "target already holds the original content; nothing written".into();
                return Ok(rep);
            }
            let is_cleaned = to.is_none() && rec.as_ref().is_some_and(|r| r.cleaned_sha256 == h);
            if !is_cleaned {
                rep.detail = format!(
                    "{} exists and is not the cleaned output metaclean wrote; refusing to overwrite (restore elsewhere with --to NEW_PATH)",
                    target.display()
                );
                return Ok(rep);
            }
            replace = Some(stamp(&fs::symlink_metadata(&target)?));
        }
    }
    if dry_run {
        rep.outcome = RestoreOutcome::Planned;
        rep.replaced_cleaned_output = replace.is_some();
        rep.detail = if replace.is_some() {
            "would replace the cleaned output with the original".into()
        } else {
            "would write the original to a new file".into()
        };
        return Ok(rep);
    }
    let tmp = temp_beside(&target, &src.data, mode)?;
    if let Some(before) = replace {
        let now = fs::symlink_metadata(&target).context("re-check target")?;
        if !now.file_type().is_file() || stamp(&now) != before {
            rep.detail = format!(
                "{} changed while restoring; left untouched",
                target.display()
            );
            return Ok(rep);
        }
        tmp.persist(&target)
            .map_err(|e| anyhow::anyhow!("atomic replace of {}: {}", target.display(), e.error))?;
        rep.replaced_cleaned_output = true;
    } else {
        tmp.persist_noclobber(&target)
            .map_err(|e| anyhow::anyhow!("write {}: {}", target.display(), e.error))?;
    }
    fsync_dir(&parent_of(&target))?;
    let back = read_source(&target, RESTORE_MAX)?;
    rep.verified = sha256_hex(&back.data) == original_hash;
    rep.outcome = RestoreOutcome::Restored;
    rep.detail = if rep.verified {
        "restored and verified by reading back".into()
    } else {
        "written, but the read-back hash differs".into()
    };
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_list_restore_refuse_clobber_and_prune() {
        let d = tempfile::tempdir().unwrap();
        let bak = d.path().join("bak");
        let f = d.path().join("doc.jpg");
        fs::write(&f, b"cleaned").unwrap();
        let (p, id) = create(&bak, &f, b"original", 0o640, &sha256_hex(b"cleaned")).unwrap();
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&bak).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let l = list(&bak, true, 1 << 20).unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].integrity, Some("ok"));
        assert_eq!(l[0].original_state, Some("cleaned_output"));

        // A file that is not the cleaned output is never clobbered.
        fs::write(&f, b"user edited this").unwrap();
        let r = restore(&bak, &id, None, false, 1 << 20).unwrap();
        assert_eq!(r.outcome, RestoreOutcome::Refused);
        assert_eq!(fs::read(&f).unwrap(), b"user edited this");
        // --to an existing path is refused too.
        let r = restore(&bak, &id, Some(&f), false, 1 << 20).unwrap();
        assert_eq!(r.outcome, RestoreOutcome::Refused);
        // --to a new path works.
        let new = d.path().join("restored.jpg");
        let r = restore(&bak, &id, Some(&new), false, 1 << 20).unwrap();
        assert_eq!(r.outcome, RestoreOutcome::Restored);
        assert!(r.verified);
        assert_eq!(fs::read(&new).unwrap(), b"original");
        assert_eq!(
            fs::metadata(&new).unwrap().permissions().mode() & 0o777,
            0o640
        );

        // Replacing the cleaned output in place (dry-run first).
        fs::write(&f, b"cleaned").unwrap();
        let r = restore(&bak, &id, None, true, 1 << 20).unwrap();
        assert_eq!(r.outcome, RestoreOutcome::Planned);
        assert_eq!(fs::read(&f).unwrap(), b"cleaned");
        let r = restore(&bak, &id, None, false, 1 << 20).unwrap();
        assert_eq!(r.outcome, RestoreOutcome::Restored);
        assert!(r.replaced_cleaned_output);
        assert_eq!(fs::read(&f).unwrap(), b"original");
        let r = restore(&bak, &id, None, false, 1 << 20).unwrap();
        assert_eq!(r.outcome, RestoreOutcome::AlreadyRestored);

        // Tampered backup is refused.
        fs::write(&p, b"tampered").unwrap();
        fs::remove_file(&new).unwrap();
        let r = restore(&bak, &id, Some(&new), false, 1 << 20).unwrap();
        assert_eq!(r.outcome, RestoreOutcome::Refused);
        assert!(!new.exists());

        // Bad ids.
        assert!(restore(&bak, "../x.bak", None, false, 1).is_err());
        assert!(restore(&bak, ".lock", None, false, 1).is_err());

        // Prune by count.
        create(&bak, &f, b"second", 0o600, "x").unwrap();
        let l = list(&bak, false, 1).unwrap();
        assert_eq!(l.len(), 2);
        let plan = prune_plan(&l, 1, 365, Utc::now());
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].id, l[1].id, "oldest goes first");
        assert_eq!(prune(&bak, &plan).unwrap().len(), 1);
        assert_eq!(list(&bak, false, 1).unwrap().len(), 1);
        // Prune by age.
        let l = list(&bak, false, 1).unwrap();
        let later = Utc::now() + chrono::Duration::days(10);
        assert_eq!(prune_plan(&l, 100, 5, later).len(), 1);
        assert!(prune_plan(&l, 100, 50, later).is_empty());
    }

    #[test]
    fn legacy_backups_need_to_and_newer_records_are_refused() {
        let d = tempfile::tempdir().unwrap();
        let bak = d.path().join("bak");
        fs::create_dir(&bak).unwrap();
        fs::write(bak.join("a.jpg.20260101T000000.abcdef.bak"), b"old").unwrap();
        let l = list(&bak, true, 1).unwrap();
        assert!(l[0].legacy);
        let r = restore(&bak, &l[0].id, None, false, 1 << 20).unwrap();
        assert_eq!(r.outcome, RestoreOutcome::Refused);
        let to = d.path().join("a.jpg");
        let r = restore(&bak, &l[0].id, Some(&to), false, 1 << 20).unwrap();
        assert_eq!(r.outcome, RestoreOutcome::Restored);

        fs::write(
            bak.join("a.jpg.20260101T000000.abcdef.bak.json"),
            br#"{"schema_version": 99}"#,
        )
        .unwrap();
        assert!(load_record(&bak.join("a.jpg.20260101T000000.abcdef.bak.json")).is_err());
        let l = list(&bak, false, 1).unwrap();
        assert!(l[0].record_error.as_deref().unwrap().contains("newer"));
    }
}
