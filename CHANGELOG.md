# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Security
- On aarch64, `O_NOFOLLOW` was hard-coded with its x86-64 value (it means
  `O_LARGEFILE` there), so an input file given as a symlink was read through
  instead of refused, and backups were opened without the flag. Output paths
  and in-place replacement have their own `lstat` checks. Now
  `libc::O_NOFOLLOW`, with a test that the open itself refuses a symlink; CI
  tests on ARM64.
- Update serde_json to 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650,
  RUSTSEC-2026-0659) and serde to 1.0.230. Lockfile-only change.

## [0.2.0] - 2026-12-03

### Added
- `inspect` takes many files and `--recursive`; reports media facts
  (MIME, dimensions, pages, frames), SHA-256, categories with their policy
  disposition, embedded thumbnails, and what the policy would remove/keep.
- Embedded thumbnail/preview inspection for JPEG (JFIF, JFXX, EXIF IFD1,
  Photoshop, MPF), PNG eXIf, WebP EXIF, MP3 APIC, PDF `/Thumb`, OOXML.
- Named removal policies (`share-online` default, `keep-color`, `strict`)
  and `[policy.NAME]` config sections; `--policy` on inspect/scrub/verify/diff;
  `metaclean policies`.
- `metaclean diff ORIGINAL CLEANED`: per-category before/after, removed/added
  fields, and a format-specific content comparison.
- Scrub results carry per-category before/after counts, source/output
  hashes, thumbnails found, and a `verification` object (re-scan method,
  integrity check, content check).
- `metaclean backups list|restore|prune` with retention
  (`backup_keep_count`, `backup_max_age_days`); in-place backups now have a
  versioned record so they can be restored atomically without clobbering.
- Lossless GIF cleaning (comments, XMP, IPTC/8BIM, unknown extensions,
  trailing data).
- `metaclean formats`, `--progress` JSON lines on stderr, complete JSON
  error documents under `--json`, `docs/json.md`.
- Read-only file-manager preview (`contrib/`: Nautilus, Dolphin, desktop entry).

### Changed
- **Breaking (JSON):** `inspect --json` is now a batch document
  (`schema_version` 2, `files[]`); `verify --json` emits `privsec.report/v1`
  with metadata values redacted unless `--show-values`.
- `inspect` of an unsupported file exits 4 (was 1) and reports the file as
  `unsupported` instead of aborting the batch.
- `verify` accepts many files and `--recursive`; exit 4 for unsupported.
- `--output-dir` with `--recursive` mirrors sub-directories (was: name
  collisions failed) and refuses symlinked directories inside it.
- PDF page thumbnails (`/Thumb`) are now removed.
- A built-in clean whose content check finds a difference now fails and
  writes nothing.
- MSRV 1.89 (file locking from std).

### Fixed
- Unsupported files were copied unchanged and reported as success; they are
  now reported as `unsupported` and nothing is written.
- In-place replacement fell back to a non-atomic copy; it now uses one atomic
  rename from a temp file in the same directory, after re-checking that the
  source was not modified or swapped.
- Predictable temporary names (`file.ext.metaclean.tmp`) replaced by random
  O_EXCL temp files.
- Backup names could collide within the same second; they are now unique and
  created with mode 0600 in a 0700 directory under `$XDG_DATA_HOME` (not cache).
- Results are now verified by re-scanning the output; outcome is explicit
  (`cleaned`, `partially_cleaned`, `unchanged`, `unsupported`, `failed`,
  `cancelled`) with documented exit codes.
- Outputs no longer overwrite existing files silently, follow symlinks, or
  target the source file.
- WebP files were re-encoded as PNG data under a `.webp` name.
- JPEGs were re-encoded at quality 75, losing quality and orientation; they are
  now stripped losslessly with orientation and ICC kept by default.
- PDF Info/XMP objects were unlinked but still written to the file; they are
  now deleted and orphans pruned.
- MP3 ID3v1/APEv2 tags were left behind and ID3 errors ignored.
- OOXML custom properties and embedded thumbnails were left behind.
- ZIP entries are size/ratio/name checked (ZIP bomb and traversal guards).
- External tools run on a private copy with a timeout.

### Added
- Several files per `scrub` call, `--output-dir`, `--overwrite`, `--no-backup`,
  `--strip-color-profile`, `--strip-orientation`.
- Config keys `keep_color_profile`, `keep_orientation`, `max_size_mb`.
- Versioned JSON reports with a per-run summary.
- Content-based format detection (renamed files are handled correctly).

### Changed
- `verify` exits 3 when removable metadata remains.
- Backups moved from `$XDG_CACHE_HOME` to `$XDG_DATA_HOME/metaclean/backups`.

## [0.1.0] - 2026-09-21

### Added
- Initial release of `metaclean`
- Metadata inspector and scrubber for images, audio, video, PDF, and Office documents
- Global flags: `--json`, `--verbose`, `--quiet`, `--config`, `--dry-run`
- Shell completions via `completions` subcommand
- XDG Base Directory support for config/cache/state
- Nix flake for reproducible builds
- GitHub Actions CI
