# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
