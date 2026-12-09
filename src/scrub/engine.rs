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

use crate::formats::content::{self, ContentCheck, ContentResult, MediaInfo};
use crate::formats::detect::detect_kind_bytes;
use crate::formats::{self, thumbs, FileKind, MetaField, Policy, Thumbnail};
use crate::scrub::{backups, external};
use crate::util::hash::sha256_hex;
use anyhow::{anyhow, bail, Context, Result};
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

/// Before/after count for one metadata category.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CategorySummary {
    pub category: String,
    /// `remove` (removable under the policy), `keep` (kept by the policy) or
    /// `content` (document content, never removed).
    pub disposition: &'static str,
    pub before: usize,
    /// Count in the written output; `None` when nothing was written
    /// (dry-run, failed, cancelled, unsupported).
    pub after: Option<usize>,
}

pub fn disposition(policy: &Policy, category: &str) -> &'static str {
    if category == "content" {
        "content"
    } else if policy.permits(&MetaField {
        key: String::new(),
        value: String::new(),
        category: category.into(),
    }) {
        "keep"
    } else {
        "remove"
    }
}

/// Per-category before/after table.
pub fn summarize(
    policy: &Policy,
    before: &[MetaField],
    after: Option<&[MetaField]>,
) -> Vec<CategorySummary> {
    let mut cats: std::collections::BTreeMap<&str, (usize, usize)> = Default::default();
    for f in before {
        cats.entry(&f.category).or_default().0 += 1;
    }
    for f in after.unwrap_or(&[]) {
        cats.entry(&f.category).or_default().1 += 1;
    }
    cats.into_iter()
        .map(|(c, (b, a))| CategorySummary {
            category: c.into(),
            disposition: disposition(policy, c),
            before: b,
            after: after.map(|_| a),
        })
        .collect()
}

/// Format-level structural check of the output.
#[derive(Debug, Clone, Serialize)]
pub struct Integrity {
    /// `image_decode`, `pdf_parse`, `package_parse`, `tag_layout` or `none`.
    pub check: &'static str,
    pub passed: bool,
}

pub fn integrity_check_name(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Jpeg | FileKind::Png | FileKind::Webp | FileKind::Gif => "image_decode",
        FileKind::Pdf => "pdf_parse",
        FileKind::Docx | FileKind::Xlsx | FileKind::Pptx => "package_parse",
        FileKind::Mp3 => "tag_layout",
        _ => "none",
    }
}

/// How a result was verified.
#[derive(Debug, Clone, Serialize)]
pub struct Verification {
    /// `builtin_rescan`, `external_rescan` or `none`.
    pub method: &'static str,
    /// The written output was scanned again.
    pub rescanned: bool,
    pub integrity: Option<Integrity>,
    /// Content comparison of original and output (built-in formats).
    pub content: Option<ContentCheck>,
    /// Removable fields left after cleaning (`None` if not rescanned).
    pub remaining: Option<usize>,
    /// Thumbnails found in the output (`None` if not checked).
    pub thumbnails_remaining: Option<usize>,
}

impl Default for Verification {
    fn default() -> Self {
        Self {
            method: "none",
            rescanned: false,
            integrity: None,
            content: None,
            remaining: None,
            thumbnails_remaining: None,
        }
    }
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
    /// Per-category before/after comparison.
    pub categories: Vec<CategorySummary>,
    /// Embedded thumbnails/previews found in the source.
    pub thumbnails: Vec<Thumbnail>,
    pub verification: Verification,
    /// Backup id for `metaclean backups restore`.
    pub backup_id: Option<String>,
    pub source_sha256: Option<String>,
    pub output_sha256: Option<String>,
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

pub(crate) struct Source {
    pub data: Vec<u8>,
    dev: u64,
    ino: u64,
    len: u64,
    mtime_ns: i128,
    pub mode: u32,
}

pub(crate) fn stamp(m: &fs::Metadata) -> (u64, u64, u64, i128) {
    (
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime() as i128 * 1_000_000_000 + m.mtime_nsec() as i128,
    )
}

/// Open without following a final symlink and read with a size cap.
pub(crate) fn read_source(path: &Path, max: u64) -> Result<Source> {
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

// O_NOFOLLOW from libc: its value is architecture-specific (0o400000 on
// x86-64, 0o100000 on aarch64), so it must not be hard-coded.
pub(crate) const O_NOFOLLOW: i32 = libc::O_NOFOLLOW;

fn default_dest(path: &Path, suffix: &str) -> PathBuf {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let name = match path.extension().and_then(|s| s.to_str()) {
        Some(e) => format!("{stem}{suffix}.{e}"),
        None => format!("{stem}{suffix}"),
    };
    path.with_file_name(name)
}

pub(crate) fn parent_of(p: &Path) -> PathBuf {
    match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

pub(crate) fn fsync_dir(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|d| d.sync_all())
        .with_context(|| format!("fsync {}", dir.display()))
}

/// Write `data` to a new private temp file beside `dest`.
pub(crate) fn temp_beside(dest: &Path, data: &[u8], mode: u32) -> Result<tempfile::NamedTempFile> {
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
        categories: vec![],
        thumbnails: vec![],
        verification: Verification::default(),
        backup_id: None,
        source_sha256: None,
        output_sha256: None,
    }
}

/// A `Failed` result for an error found before `scrub_one` could run.
pub fn failed_result(path: &Path, opts: &ScrubOpts<'_>, error: String) -> ScrubResult {
    let mut r = base_result(path, opts);
    r.outcome = Some(Outcome::Failed);
    r.error = Some(error);
    r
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
    r.source_sha256 = Some(sha256_hex(&src.data));
    r.thumbnails = thumbs::thumbnails(kind, &src.data);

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
            r.categories = summarize(&opts.policy, &r.found, Some(&r.found));
            r.verification.method = "builtin_rescan";
            r.outcome = (!opts.dry_run).then_some(Outcome::Unchanged);
            r.actions
                .push("no removable metadata found; nothing written".into());
            return Ok(());
        }
        if opts.dry_run {
            r.remaining = removable;
            r.kept = perm;
            r.categories = summarize(&opts.policy, &r.found, None);
            r.actions.push("dry-run: no files written".into());
            return Ok(());
        }
        let (out, actions) = formats::strip(kind, &src.data, &opts.policy).expect("supported")?;
        r.actions.extend(actions);
        formats::validate(kind, &out).context("post-clean validation")?;
        r.verification.integrity = Some(Integrity {
            check: integrity_check_name(kind),
            passed: true,
        });
        let check = content::compare(kind, &src.data, &out);
        if check.result == ContentResult::Differs {
            bail!(
                "content check ({}) found the cleaned output differs from the original; nothing written",
                check.method
            );
        }
        r.verification.content = Some(check);
        let after = formats::scan(kind, &out)
            .expect("supported")
            .context("post-clean verification")?;
        r.verified = true;
        r.verification.method = "builtin_rescan";
        r.verification.rescanned = true;
        r.verification.thumbnails_remaining = Some(thumbs::thumbnails(kind, &out).len());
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
                r.verification.method = "external_rescan";
                r.verification.rescanned = true;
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

    if r.found.is_empty() && r.verification.method == "external_rescan" {
        if let Ok(before) = external::inspect_bytes(&src.data, path, &parent_of(&dest)) {
            r.found = before;
        }
    }
    r.categories = summarize(
        &opts.policy,
        &r.found,
        r.verification.rescanned.then_some(&after[..]),
    );
    let (kept, remaining): (Vec<_>, Vec<_>) =
        after.into_iter().partition(|f| opts.policy.permits(f));
    r.kept = kept;
    r.remaining = remaining;
    if r.verification.rescanned {
        r.verification.remaining = Some(r.remaining.len());
    }
    let cleaned_sha = sha256_hex(&cleaned);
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
            let (b, id) =
                backups::create(opts.backup_dir, path, &src.data, src.mode, &cleaned_sha)?;
            r.actions
                .push(format!("backed up original to {}", b.display()));
            r.backup = Some(b.display().to_string());
            r.backup_id = Some(id);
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
    r.output_sha256 = Some(cleaned_sha);
    r.outcome = Some(outcome);
    Ok(())
}

/// Everything `inspect` learns about one file.
pub struct Inspected {
    pub kind: FileKind,
    pub tool: String,
    pub fields: Vec<MetaField>,
    pub thumbnails: Vec<Thumbnail>,
    pub media: MediaInfo,
    pub size: u64,
    pub sha256: String,
    pub data: Vec<u8>,
}

/// Error from `inspect` when no inspector exists for the format.
#[derive(Debug, thiserror::Error)]
#[error("no inspector for {0} files (install exiftool for broader format support)")]
pub struct Unsupported(pub &'static str);

/// Inspect a file without modifying it.
pub fn inspect(path: &Path, allow_external: bool, max_bytes: u64) -> Result<Inspected> {
    let src = read_source(path, max_bytes)?;
    let kind = detect_kind_bytes(&src.data, path);
    let (tool, fields) = if let Some(found) = formats::scan(kind, &src.data) {
        ("builtin".to_string(), found?)
    } else if allow_external && external::exiftool_available() {
        let near = std::env::temp_dir();
        (
            "exiftool".to_string(),
            external::inspect_bytes(&src.data, path, &near)?,
        )
    } else {
        return Err(Unsupported(kind.as_str()).into());
    };
    Ok(Inspected {
        kind,
        tool,
        fields,
        thumbnails: thumbs::thumbnails(kind, &src.data),
        media: content::media_info(kind, &src.data),
        size: src.data.len() as u64,
        sha256: sha256_hex(&src.data),
        data: src.data,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn o_nofollow_refuses_a_symlink_on_this_architecture() {
        use std::os::unix::fs::OpenOptionsExt;
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join("target");
        std::fs::write(&target, b"x").unwrap();
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let err = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW)
            .open(&link)
            .expect_err("O_NOFOLLOW must refuse to open through a symlink");
        assert_eq!(err.raw_os_error(), Some(libc::ELOOP));
    }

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
    fn result_carries_verification_categories_and_hashes() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("photo.jpg");
        fs::write(&src, jpeg()).unwrap();
        let c = AtomicBool::new(false);
        let r = scrub_one(&src, &opts(&c, &d.path().join("bak")));
        let v = &r.verification;
        assert_eq!(v.method, "builtin_rescan");
        assert!(v.rescanned);
        assert_eq!(v.remaining, Some(0));
        assert_eq!(v.thumbnails_remaining, Some(0));
        assert!(v.integrity.as_ref().unwrap().passed);
        assert_eq!(v.content.as_ref().unwrap().result, ContentResult::Identical);
        let cam = r
            .categories
            .iter()
            .find(|c| c.category == "camera")
            .unwrap();
        assert_eq!(
            (cam.before, cam.after, cam.disposition),
            (1, Some(0), "remove")
        );
        let o = r
            .categories
            .iter()
            .find(|c| c.category == "orientation")
            .unwrap();
        assert_eq!((o.after, o.disposition), (Some(1), "keep"));
        let out = fs::read(d.path().join("photo.cleaned.jpg")).unwrap();
        assert_eq!(r.output_sha256.as_deref(), Some(sha256_hex(&out).as_str()));
        assert_eq!(
            r.source_sha256.as_deref(),
            Some(sha256_hex(&jpeg()).as_str())
        );

        // Dry-run: categories without `after`.
        let mut o = opts(&c, d.path());
        o.dry_run = true;
        o.overwrite = true;
        let r = scrub_one(&src, &o);
        assert!(r.categories.iter().all(|c| c.after.is_none()));
    }

    #[test]
    fn in_place_backup_has_record_for_restore() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("p.jpg");
        fs::write(&src, jpeg()).unwrap();
        let bak = d.path().join("bak");
        let c = AtomicBool::new(false);
        let mut o = opts(&c, &bak);
        o.in_place = true;
        let r = scrub_one(&src, &o);
        let id = r.backup_id.unwrap();
        let rec = backups::load_record(&bak.join(format!("{id}.json")))
            .unwrap()
            .unwrap();
        assert_eq!(rec.original_sha256, sha256_hex(&jpeg()));
        assert_eq!(rec.cleaned_sha256, sha256_hex(&fs::read(&src).unwrap()));
        let rr = backups::restore(&bak, &id, None, false, 1 << 30).unwrap();
        assert_eq!(rr.outcome, backups::RestoreOutcome::Restored);
        assert_eq!(fs::read(&src).unwrap(), jpeg());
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
        let (clean, _) = formats::jpeg::strip(&jpeg(), &Policy::strict()).unwrap();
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
