//! Scrub pipeline: read once → detect → scan → strip → validate → re-scan
//! (verification) → write atomically → report an explicit outcome.
//!
//! Guarantees:
//! - Nothing is written for unsupported, unchanged, failed or cancelled files.
//! - Outputs are created through a randomly named O_EXCL temp file in the
//!   destination directory and renamed into place; existing files are never
//!   overwritten unless `overwrite` is set.
//! - In-place replacement keeps a backup (unique name, 0600), checks the
//!   source was not modified or swapped since it was read, preserves its
//!   permission bits, and replaces it with a single atomic rename.
//! - Symlinks are refused as sources and as destinations.

use crate::formats::detect::detect_kind_bytes;
use crate::formats::{self, FileKind, MetaField, Policy};
use crate::scrub::external;
use anyhow::{anyhow, bail, Context, Result};
use chrono::Utc;
use serde::Serialize;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Output written and verified free of removable metadata.
    Cleaned,
    /// Output written, but some removable metadata remains (or could not be verified).
    PartiallyCleaned,
    /// No removable metadata found; nothing written.
    Unchanged,
    /// No safe cleaner for this format; nothing written.
    Unsupported,
    /// An error occurred; nothing written.
    Failed,
    /// Stopped before writing; nothing written.
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScrubResult {
    pub source: String,
    pub kind: String,
    /// `None` for `--dry-run`.
    pub outcome: Option<Outcome>,
    pub output: Option<String>,
    pub backup: Option<String>,
    pub dry_run: bool,
    pub in_place: bool,
    pub tool: String,
    pub actions: Vec<String>,
    /// Metadata found before cleaning.
    pub found: Vec<MetaField>,
    /// Removable metadata still present after cleaning.
    pub remaining: Vec<MetaField>,
    /// Metadata intentionally kept (policy) or document content never removed.
    pub kept: Vec<MetaField>,
    pub verified: bool,
    pub error: Option<String>,
}

pub struct ScrubOpts<'a> {
    pub dry_run: bool,
    pub in_place: bool,
    pub output: Option<&'a Path>,
    pub suffix: &'a str,
    pub overwrite: bool,
    pub backup: bool,
    pub backup_dir: &'a Path,
    pub policy: Policy,
    pub allow_external: bool,
    pub max_bytes: u64,
    pub cancel: &'a AtomicBool,
}

struct Source {
    data: Vec<u8>,
    dev: u64,
    ino: u64,
    len: u64,
    mtime_ns: i128,
    mode: u32,
}

fn stamp(m: &fs::Metadata) -> (u64, u64, u64, i128) {
    (
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime() as i128 * 1_000_000_000 + m.mtime_nsec() as i128,
    )
}

/// Open without following a final symlink and read with a size cap.
fn read_source(path: &Path, max: u64) -> Result<Source> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(path)
        .with_context(|| format!("open {} (symlinks are not followed)", path.display()))?;
    let meta = f.metadata()?;
    if !meta.file_type().is_file() {
        bail!("{} is not a regular file", path.display());
    }
    if meta.len() > max {
        bail!(
            "{} is {} MiB, above the {} MiB limit",
            path.display(),
            meta.len() >> 20,
            max >> 20
        );
    }
    let mut data = Vec::with_capacity(meta.len() as usize);
    f.take(max + 1).read_to_end(&mut data)?;
    if data.len() as u64 > max {
        bail!(
            "{} grew beyond the size limit while reading",
            path.display()
        );
    }
    let (dev, ino, len, mtime_ns) = stamp(&meta);
    Ok(Source {
        data,
        dev,
        ino,
        len,
        mtime_ns,
        mode: meta.permissions().mode() & 0o7777,
    })
}

const O_NOFOLLOW: i32 = 0o400000;

fn default_dest(path: &Path, suffix: &str) -> PathBuf {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let name = match path.extension().and_then(|s| s.to_str()) {
        Some(e) => format!("{stem}{suffix}.{e}"),
        None => format!("{stem}{suffix}"),
    };
    path.with_file_name(name)
}

fn parent_of(p: &Path) -> PathBuf {
    match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

fn fsync_dir(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|d| d.sync_all())
        .with_context(|| format!("fsync {}", dir.display()))
}

/// Write `data` to a new private temp file beside `dest`.
fn temp_beside(dest: &Path, data: &[u8], mode: u32) -> Result<tempfile::NamedTempFile> {
    let dir = parent_of(dest);
    let mut t = tempfile::Builder::new()
        .prefix(".metaclean-")
        .suffix(".tmp")
        .tempfile_in(&dir)
        .with_context(|| format!("create temporary file in {}", dir.display()))?;
    t.write_all(data)?;
    t.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    t.as_file().sync_all()?;
    Ok(t)
}

fn write_backup(dir: &Path, name: &str, data: &[u8]) -> Result<PathBuf> {
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    let mut t = tempfile::Builder::new()
        .prefix(&format!("{name}.{}.", Utc::now().format("%Y%m%dT%H%M%S")))
        .suffix(".bak")
        .rand_bytes(6)
        .tempfile_in(dir)?;
    t.write_all(data)?;
    t.as_file().sync_all()?;
    let (_, p) = t.keep().context("persist backup")?;
    fsync_dir(dir)?;
    Ok(p)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => false,
    }
}

fn base_result(path: &Path, opts: &ScrubOpts<'_>) -> ScrubResult {
    ScrubResult {
        source: path.display().to_string(),
        kind: FileKind::Unknown.as_str().into(),
        outcome: None,
        output: None,
        backup: None,
        dry_run: opts.dry_run,
        in_place: opts.in_place,
        tool: "builtin".into(),
        actions: vec![],
        found: vec![],
        remaining: vec![],
        kept: vec![],
        verified: false,
        error: None,
    }
}

/// Scrub a single file. Never returns `Err`: every failure becomes an
/// `Outcome::Failed` result so batch runs report per-file results.
pub fn scrub_one(path: &Path, opts: &ScrubOpts<'_>) -> ScrubResult {
    let mut r = base_result(path, opts);
    if let Err(e) = scrub_inner(path, opts, &mut r) {
        r.outcome = Some(Outcome::Failed);
        r.error = Some(format!("{e:#}"));
        r.output = None;
    }
    r
}

fn cancelled(opts: &ScrubOpts<'_>, r: &mut ScrubResult) -> bool {
    if opts.cancel.load(Ordering::SeqCst) {
        r.outcome = Some(Outcome::Cancelled);
        r.output = None;
        true
    } else {
        false
    }
}

fn scrub_inner(path: &Path, opts: &ScrubOpts<'_>, r: &mut ScrubResult) -> Result<()> {
    if cancelled(opts, r) {
        return Ok(());
    }
    let src = read_source(path, opts.max_bytes)?;
    let kind = detect_kind_bytes(&src.data, path);
    r.kind = kind.as_str().into();

    let dest = if opts.in_place {
        path.to_path_buf()
    } else {
        opts.output
            .map(Path::to_path_buf)
            .unwrap_or_else(|| default_dest(path, opts.suffix))
    };
    if !opts.in_place {
        if let Ok(m) = fs::symlink_metadata(&dest) {
            if m.file_type().is_symlink() {
                bail!(
                    "output {} is a symlink; refusing to write through it",
                    dest.display()
                );
            }
            if same_file(&dest, path) {
                bail!(
                    "output {} is the source file; use --in-place instead",
                    dest.display()
                );
            }
            if !opts.overwrite {
                bail!(
                    "output {} already exists (use --overwrite to replace it)",
                    dest.display()
                );
            }
        }
    }

    // Built-in formats: lossless, verified.
    let (cleaned, after) = if formats::builtin_supported(kind) {
        let found = formats::scan(kind, &src.data).expect("supported")?;
        let (perm, removable): (Vec<_>, Vec<_>) =
            found.iter().cloned().partition(|f| opts.policy.permits(f));
        r.found = found;
        if removable.is_empty() {
            r.kept = perm;
            r.verified = true;
            r.outcome = (!opts.dry_run).then_some(Outcome::Unchanged);
            r.actions
                .push("no removable metadata found; nothing written".into());
            return Ok(());
        }
        if opts.dry_run {
            r.remaining = removable;
            r.kept = perm;
            r.actions.push("dry-run: no files written".into());
            return Ok(());
        }
        let (out, actions) = formats::strip(kind, &src.data, &opts.policy).expect("supported")?;
        r.actions.extend(actions);
        formats::validate(kind, &out).context("post-clean validation")?;
        let after = formats::scan(kind, &out)
            .expect("supported")
            .context("post-clean verification")?;
        r.verified = true;
        (out, after)
    } else if opts.allow_external && external::available() {
        if opts.dry_run {
            r.tool = external::tool_name().into();
            r.actions
                .push(format!("dry-run: would clean with {}", r.tool));
            return Ok(());
        }
        let (out, tool, actions) = external::clean_bytes(&src.data, path, &parent_of(&dest))?;
        r.tool = tool;
        r.actions.extend(actions);
        match external::inspect_bytes(&out, path, &parent_of(&dest)) {
            Ok(after) => {
                r.verified = true;
                (out, after)
            }
            Err(e) => {
                r.actions.push(format!("could not verify result: {e:#}"));
                (out, vec![])
            }
        }
    } else {
        r.outcome = (!opts.dry_run).then_some(Outcome::Unsupported);
        r.actions.push(format!(
            "no verified cleaner for {}; nothing written{}",
            kind.as_str(),
            if external::available() {
                ""
            } else {
                " (install exiftool or mat2 for more formats)"
            }
        ));
        return Ok(());
    };

    let (kept, remaining): (Vec<_>, Vec<_>) =
        after.into_iter().partition(|f| opts.policy.permits(f));
    r.kept = kept;
    r.remaining = remaining;
    let outcome = if r.verified && r.remaining.is_empty() {
        Outcome::Cleaned
    } else {
        Outcome::PartiallyCleaned
    };

    if cancelled(opts, r) {
        return Ok(());
    }
    let mode = if opts.in_place {
        src.mode
    } else {
        src.mode & 0o666
    };
    let tmp = temp_beside(&dest, &cleaned, mode)?;

    if opts.in_place {
        if opts.backup {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("file");
            let b = write_backup(opts.backup_dir, name, &src.data)?;
            r.actions
                .push(format!("backed up original to {}", b.display()));
            r.backup = Some(b.display().to_string());
        }
        // TOCTOU guard: the path must still be the exact file we read.
        let now = fs::symlink_metadata(path).context("re-check source before replacing")?;
        if !now.file_type().is_file() || stamp(&now) != (src.dev, src.ino, src.len, src.mtime_ns) {
            bail!(
                "{} changed while it was being cleaned; original left untouched",
                path.display()
            );
        }
        if cancelled(opts, r) {
            return Ok(());
        }
        tmp.persist(path)
            .map_err(|e| anyhow!("atomic replace of {} failed: {}", path.display(), e.error))?;
        r.actions.push("replaced original atomically".into());
    } else if opts.overwrite {
        tmp.persist(&dest)
            .map_err(|e| anyhow!("write {} failed: {}", dest.display(), e.error))?;
    } else {
        tmp.persist_noclobber(&dest)
            .map_err(|e| anyhow!("write {} failed: {}", dest.display(), e.error))?;
    }
    fsync_dir(&parent_of(&dest))?;
    r.output = Some(dest.display().to_string());
    r.outcome = Some(outcome);
    Ok(())
}

/// Inspect a file without modifying it.
pub fn inspect(
    path: &Path,
    allow_external: bool,
    max_bytes: u64,
) -> Result<(FileKind, String, Vec<MetaField>)> {
    let src = read_source(path, max_bytes)?;
    let kind = detect_kind_bytes(&src.data, path);
    if let Some(found) = formats::scan(kind, &src.data) {
        return Ok((kind, "builtin".into(), found?));
    }
    if allow_external && external::exiftool_available() {
        let fields = external::inspect_bytes(&src.data, path, &std::env::temp_dir())?;
        return Ok((kind, "exiftool".into(), fields));
    }
    bail!(
        "no inspector for {} files (install exiftool for broader format support)",
        kind.as_str()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts<'a>(cancel: &'a AtomicBool, backup_dir: &'a Path) -> ScrubOpts<'a> {
        ScrubOpts {
            dry_run: false,
            in_place: false,
            output: None,
            suffix: ".cleaned",
            overwrite: false,
            backup: true,
            backup_dir,
            policy: Policy::default(),
            allow_external: false,
            max_bytes: 64 << 20,
            cancel,
        }
    }

    fn jpeg() -> Vec<u8> {
        crate::formats::jpeg::tests::sample_with_metadata(6)
    }

    #[test]
    fn copy_mode_writes_verified_output_and_keeps_original() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("photo.jpg");
        fs::write(&src, jpeg()).unwrap();
        let c = AtomicBool::new(false);
        let r = scrub_one(&src, &opts(&c, &d.path().join("bak")));
        assert_eq!(r.outcome, Some(Outcome::Cleaned), "{r:?}");
        assert!(r.verified);
        assert_eq!(fs::read(&src).unwrap(), jpeg(), "original untouched");
        assert!(d.path().join("photo.cleaned.jpg").exists());
        // Second run refuses to clobber.
        let again = scrub_one(&src, &opts(&c, &d.path().join("bak")));
        assert_eq!(again.outcome, Some(Outcome::Failed));
        assert!(again.error.unwrap().contains("already exists"));
        // No temp files left.
        assert!(fs::read_dir(d.path()).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")));
    }

    #[test]
    fn unsupported_writes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("notes.bin");
        fs::write(&src, b"\x00\x01binary").unwrap();
        let c = AtomicBool::new(false);
        let r = scrub_one(&src, &opts(&c, d.path()));
        assert_eq!(r.outcome, Some(Outcome::Unsupported));
        assert!(r.output.is_none());
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn unchanged_when_no_metadata() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("clean.jpg");
        let (clean, _) = formats::jpeg::strip(
            &jpeg(),
            &Policy {
                keep_color_profile: false,
                keep_orientation: false,
            },
        )
        .unwrap();
        fs::write(&src, clean).unwrap();
        let c = AtomicBool::new(false);
        let r = scrub_one(&src, &opts(&c, d.path()));
        assert_eq!(r.outcome, Some(Outcome::Unchanged));
        assert!(!d.path().join("clean.cleaned.jpg").exists());
    }

    #[test]
    fn in_place_is_atomic_with_unique_private_backup_and_mode_preserved() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("p.jpg");
        fs::write(&src, jpeg()).unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o640)).unwrap();
        let bak = d.path().join("bak");
        let c = AtomicBool::new(false);
        let mut o = opts(&c, &bak);
        o.in_place = true;
        let r1 = scrub_one(&src, &o);
        assert_eq!(r1.outcome, Some(Outcome::Cleaned), "{r1:?}");
        assert_eq!(
            fs::metadata(&src).unwrap().permissions().mode() & 0o777,
            0o640
        );
        let b1 = PathBuf::from(r1.backup.unwrap());
        assert_eq!(fs::read(&b1).unwrap(), jpeg());
        assert_eq!(
            fs::metadata(&b1).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Re-add metadata and clean again within the same second: no collision.
        fs::write(&src, jpeg()).unwrap();
        let r2 = scrub_one(&src, &o);
        assert_ne!(r2.backup.unwrap(), b1.display().to_string());
    }

    #[test]
    fn symlinks_are_refused_both_ways() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("real.jpg");
        fs::write(&real, jpeg()).unwrap();
        let link = d.path().join("link.jpg");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let c = AtomicBool::new(false);
        let r = scrub_one(&link, &opts(&c, d.path()));
        assert_eq!(r.outcome, Some(Outcome::Failed));

        let victim = d.path().join("victim.txt");
        fs::write(&victim, b"keep me").unwrap();
        let out_link = d.path().join("out.jpg");
        std::os::unix::fs::symlink(&victim, &out_link).unwrap();
        let mut o = opts(&c, d.path());
        o.output = Some(&out_link);
        o.overwrite = true;
        let r = scrub_one(&real, &o);
        assert_eq!(r.outcome, Some(Outcome::Failed));
        assert_eq!(fs::read(&victim).unwrap(), b"keep me");
    }

    #[test]
    fn output_equal_to_source_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("a.jpg");
        fs::write(&src, jpeg()).unwrap();
        let c = AtomicBool::new(false);
        let mut o = opts(&c, d.path());
        o.output = Some(&src);
        o.overwrite = true;
        let r = scrub_one(&src, &o);
        assert_eq!(r.outcome, Some(Outcome::Failed));
        assert_eq!(fs::read(&src).unwrap(), jpeg());
    }

    #[test]
    fn cancelled_and_malformed_write_nothing() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("a.jpg");
        fs::write(&src, jpeg()).unwrap();
        let c = AtomicBool::new(true);
        let r = scrub_one(&src, &opts(&c, d.path()));
        assert_eq!(r.outcome, Some(Outcome::Cancelled));
        let bad = d.path().join("bad.jpg");
        fs::write(&bad, b"\xFF\xD8\xFF\xE1\xFF\xFFtruncated").unwrap();
        let c = AtomicBool::new(false);
        let r = scrub_one(&bad, &opts(&c, d.path()));
        assert_eq!(r.outcome, Some(Outcome::Failed));
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 2);
    }

    #[test]
    fn dry_run_reports_without_writing() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("a.jpg");
        fs::write(&src, jpeg()).unwrap();
        let c = AtomicBool::new(false);
        let mut o = opts(&c, d.path());
        o.dry_run = true;
        let r = scrub_one(&src, &o);
        assert_eq!(r.outcome, None);
        assert!(!r.remaining.is_empty());
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn size_limit_is_enforced() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("a.jpg");
        fs::write(&src, jpeg()).unwrap();
        let c = AtomicBool::new(false);
        let mut o = opts(&c, d.path());
        o.max_bytes = 10;
        assert_eq!(scrub_one(&src, &o).outcome, Some(Outcome::Failed));
    }
}
