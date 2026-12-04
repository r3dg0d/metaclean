# metaclean

Metadata **inspector** and **scrubber** for privacy-sensitive files.

Built-in, lossless, verified cleaning for **JPEG, PNG, WebP, GIF, MP3, PDF, DOCX, XLSX, PPTX**.
Other formats (HEIC, MP4, MOV, FLAC, WAV, …) are cleaned only when
[`mat2`](https://0xacab.org/jvoisin/mat2) or [`exiftool`](https://exiftool.org) is installed;
otherwise they are reported as **unsupported** and left alone.

Owner: **r3dg0d** · License: **MIT**

## Safety defaults

- Originals are never modified by default. A cleaned copy is written as
  `name.cleaned.ext` beside the file, or to `--output` / `--output-dir`.
- Existing files are never overwritten unless you pass `--overwrite`.
  Symlinks are refused as inputs and as outputs.
- `--in-place` keeps a backup of the original under
  `$XDG_DATA_HOME/metaclean/backups/` (mode 0600, unique name), checks that
  the file was not changed or swapped while being cleaned, and replaces it
  with one atomic rename. File permissions are preserved.
- Outputs are written through a randomly named temporary file in the
  destination directory, so a crash never leaves a half-written output.
- `--dry-run` lists what would be removed without writing anything.

## How cleaning works

Every file goes through the same steps: read → detect format from content →
list metadata → strip → check that the result still parses or decodes →
**list metadata again**. A file is reported as `cleaned` only if that
second listing finds nothing removable. Built-in formats also get a **content
check** that compares the original and the output (decoded pixels or GIF
frames, MP3 audio bytes, PDF page content streams, OOXML content parts); if
they differ the file fails and nothing is written.

| Format | Removed | Kept by default |
|---|---|---|
| JPEG | EXIF, XMP, IPTC/Photoshop, MPF and other APPn, comments, JFIF/JFXX thumbnails, data after end of image | ICC profile, orientation (as a one-tag EXIF block). **Pixels are byte-identical** (no re-encode). |
| PNG | tEXt/zTXt/iTXt, eXIf, tIME, unknown ancillary chunks, data after IEND | colour chunks (iCCP, sRGB, gAMA, cHRM…). Lossless. |
| WebP | EXIF, XMP, unknown chunks (VP8X flags fixed) | ICCP. Lossless. |
| GIF | comments, XMP, 8BIM/IPTC and unknown application extensions, data after the trailer | frames, timing, plain-text extensions, loop extension, ICC (`ICCRGBG1012`). Lossless. |
| MP3 | ID3v2 (all), APEv2, ID3v1, ID3v1 TAG+ | audio frames untouched |
| PDF | Info dictionary, XMP streams, PieceInfo/LastModified, page thumbnails (`/Thumb`), trailer ID, orphaned objects, incremental-update history | all page content |
| DOCX/XLSX/PPTX | core, extended and custom properties, embedded thumbnail, ZIP timestamps/extra fields/comment | all document content |

What is kept is chosen by a **removal policy** (see below);
`--strip-color-profile` / `--strip-orientation` make any policy stricter.

**Not supported (no built-in cleaner):** TIFF and camera RAW (offset-based
IFD structures cannot be rewritten losslessly without a full TIFF writer),
HEIC/AVIF, MP4/MOV, FLAC, WAV, SVG, ODF. These are reported as `unsupported`
unless mat2/exiftool is installed and allowed.

### Embedded thumbnails

`inspect`, `scrub` and `verify` report embedded thumbnails and previews with
location, size and (where cheap) dimensions: JPEG JFIF/JFXX, EXIF IFD1,
Photoshop resources and MPF secondary images; PNG `eXIf` and WebP `EXIF`
thumbnails; MP3 attached pictures (APIC); PDF page thumbnails; the OOXML
`docProps/thumbnail.*`. A thumbnail can show the picture before it was
cropped. All of them are removed by `scrub`.

### Removal policies

| policy | keeps | use |
|---|---|---|
| `share-online` (default) | colour profile, JPEG orientation | publish/share: everything identifying goes, the file still looks right |
| `keep-color` | colour profile | also drop orientation |
| `strict` | nothing | remove everything removable (colours/rotation may change) |

Choose with `--policy NAME` (`-p`) on `inspect`, `scrub`, `verify`, `diff`, or
set `policy = "NAME"` in the config. Define your own:

```toml
[policy.photos]
description = "phone pictures"
keep_color_profile = true
keep_orientation = true
```

Only two categories can be kept, because only they can be preserved
losslessly and carry no identity; every other removable category is always
removed. Unknown keys in a policy section are an error, and unset toggles
mean *remove*. **No policy removes document content** — there is no content
transformation in metaclean.

**Not removed, by design (document content):** PDF annotations, form
values, attachments and JavaScript; Office comments and tracked-change
authors. `inspect` and `verify` list these under `content` so you can
decide. Encrypted PDFs/packages are refused. The MP3 Xing/LAME header (encoder
version) is part of the audio stream and is kept.

### Outcomes and exit codes

| outcome | meaning | written? |
|---|---|---|
| `cleaned` | verified: nothing removable left | yes |
| `partially_cleaned` | something removable remains, or an external tool's result could not be verified | yes |
| `unchanged` | nothing removable found | no |
| `unsupported` | no safe cleaner for the format | no |
| `failed` | error (malformed file, output exists, size limit…) | no |
| `cancelled` | Ctrl+C / SIGTERM before the file was written | no |

Exit code: `0` all cleaned / unchanged / clean · `1` an error or failed file ·
`2` usage error · `3` metadata remains (partially cleaned, or `verify` found
some), content differs (`diff`), restore refused, or `backups prune` needs
`--yes` · `4` unsupported files present · `130` cancelled.

### Backups

`scrub --in-place` keeps the original under
`$XDG_DATA_HOME/metaclean/backups/` (0600 files, 0700 directory) with a
`<id>.json` record (`schema_version` 1: original path, mode and SHA-256 of
the original and of the cleaned file).

```bash
metaclean backups list --verify          # integrity + state of each original
metaclean backups restore ID             # atomic; only replaces the exact cleaned output
metaclean backups restore ID --to copy.jpg
metaclean backups prune                  # shows what retention would delete
metaclean backups prune --yes            # deletes permanently
```

Restore **never clobbers**: it writes to a path that does not exist, or
replaces the original path only when the file there is byte-for-byte the
cleaned output metaclean wrote (checked by hash, re-checked right before the
atomic rename). The restored file is read back and compared. Backups from
metaclean 0.1 have no record and need `--to`. Pruning never runs
automatically; retention defaults to the newest 50 backups and 90 days
(`backup_keep_count`, `backup_max_age_days`, or `--keep` /
`--older-than-days`).

### Archive safety

OOXML packages are rebuilt in memory, never extracted. Entries with `..`,
absolute or backslash names, duplicates, and encrypted entries are refused.
Expansion is capped at 1 GiB in total, and an entry over 1 MiB with a
compression ratio above 200:1 is refused. Input files are capped at
`max_size_mb` (default 1024).

## Commands

```bash
metaclean inspect photo.jpg
metaclean inspect -r ~/Pictures/export        # batch, read-only
metaclean scrub photo.jpg
metaclean scrub -p strict photo.jpg
metaclean scrub --output /tmp/clean.jpg photo.jpg
metaclean scrub --in-place photo.jpg
metaclean scrub a.jpg b.pdf c.docx --output-dir ~/clean
metaclean scrub --recursive ~/Pictures/export
metaclean verify photo.cleaned.jpg
metaclean --json verify -r ~/clean            # privsec.report/v1
metaclean diff photo.jpg photo.cleaned.jpg    # before/after + content check
metaclean --dry-run scrub photo.jpg
metaclean --json inspect photo.jpg
metaclean policies
metaclean formats
metaclean completions bash
```

`--output-dir DIR` writes `name.cleaned.ext` into `DIR`; with `--recursive`
the sub-directory structure is mirrored so equal names do not collide.
Existing outputs are never replaced without `--overwrite`, and symlinked
directories inside `DIR` are refused.

Global flags: `--json` `--verbose` `--quiet` `--config` `--dry-run`
`--progress` (JSON progress lines on stderr) `--help` `--version`

## JSON output

Every command has stable JSON for scripts and the PrivSec widget:
`inspect` (schema_version 2), `scrub`, `diff`, `policies`, `formats`,
`backups …` (schema_version 1), and `verify` in the suite's
`privsec.report/v1` envelope (metadata values redacted unless
`--show-values`). Full shapes: [docs/json.md](docs/json.md).

## File-manager integration

`contrib/` has a read-only preview: a Nautilus script, a Dolphin service menu
and an "Open With" desktop entry that open a terminal with
`metaclean inspect` for the selected files. Nothing is cleaned on click.
See [contrib/README.md](contrib/README.md).

## Config (XDG)

`~/.config/metaclean/config.toml`:

```toml
prefer_exiftool = true      # allow exiftool for formats without a built-in cleaner
prefer_mat2 = true          # allow mat2 for formats without a built-in cleaner
default_suffix = ".cleaned"
policy = "share-online"     # default removal policy
keep_color_profile = true   # legacy: false makes every policy drop colour profiles
keep_orientation = true     # legacy: false makes every policy drop orientation
max_size_mb = 1024
backup_keep_count = 50      # used by `backups prune`
backup_max_age_days = 90

[policy.photos]             # optional user policies
description = "phone pictures"
keep_color_profile = true
keep_orientation = true
```

Simple `key = value` lines and `[policy.NAME]` sections are supported (or a
JSON file with the same keys and a `policies` object).

## Install

```bash
cargo install --path .
# optional backends
# sudo apt install libimage-exiftool-perl mat2
```

## Development

```bash
cargo test
cargo build --release
cargo run -- --help
```

## Limitations

- Only the two policy toggles exist; metaclean cannot keep, say, timestamps
  while dropping GPS, because EXIF/XMP are removed as whole blocks.
- The content check compares what metaclean can decode: for PDFs, page
  content streams (not fonts/images they reference); for images, pixels as
  decoded without applying colour profiles or orientation.
- Thumbnail dimensions are read from headers only; some (PDF `/Thumb`
  streams without size keys, WMF/EMF Office previews) are reported without
  them.
- exiftool-based inspection is used only when no built-in parser exists and
  is marked with `tool: "exiftool"` / medium confidence.
- No TIFF/RAW, HEIC, video, FLAC, WAV, SVG or ODF built-in cleaner.

## Disclaimer

Removing metadata reduces what a file reveals; it does not make a file anonymous. Pixels, audio,
document text, writing style, compression fingerprints and anything visible in the content can
still identify you, and copies of the original may exist elsewhere (backups, cloud sync, the
`--in-place` backup directory). Deleting the original does not reliably erase it from SSDs or
copy-on-write file systems.
