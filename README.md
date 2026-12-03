# metaclean

Metadata **inspector** and **scrubber** for privacy-sensitive files.

Built-in, lossless, verified cleaning for **JPEG, PNG, WebP, MP3, PDF, DOCX, XLSX, PPTX**.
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
second listing finds nothing removable.

| Format | Removed | Kept by default |
|---|---|---|
| JPEG | EXIF, XMP, IPTC/Photoshop, MPF and other APPn, comments, JFIF/JFXX thumbnails, data after end of image | ICC profile, orientation (as a one-tag EXIF block). **Pixels are byte-identical** (no re-encode). |
| PNG | tEXt/zTXt/iTXt, eXIf, tIME, unknown ancillary chunks, data after IEND | colour chunks (iCCP, sRGB, gAMA, cHRM…). Lossless. |
| WebP | EXIF, XMP, unknown chunks (VP8X flags fixed) | ICCP. Lossless. |
| MP3 | ID3v2 (all), APEv2, ID3v1, ID3v1 TAG+ | audio frames untouched |
| PDF | Info dictionary, XMP streams, PieceInfo/LastModified, trailer ID, orphaned objects, incremental-update history | all page content |
| DOCX/XLSX/PPTX | core, extended and custom properties, embedded thumbnail, ZIP timestamps/extra fields/comment | all document content |

Use `--strip-color-profile` / `--strip-orientation` (or the config keys) to
remove the kept items too.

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

Exit code: `0` all cleaned or unchanged · `1` an error or failed file ·
`3` metadata remains (partially cleaned, or `verify` found some) ·
`4` unsupported files present · `130` cancelled.

### Archive safety

OOXML packages are rebuilt in memory, never extracted. Entries with `..`,
absolute or backslash names, duplicates, and encrypted entries are refused.
Expansion is capped at 1 GiB in total, and an entry over 1 MiB with a
compression ratio above 200:1 is refused. Input files are capped at
`max_size_mb` (default 1024).

## Commands

```bash
metaclean inspect photo.jpg
metaclean scrub photo.jpg
metaclean scrub --output /tmp/clean.jpg photo.jpg
metaclean scrub --in-place photo.jpg
metaclean scrub a.jpg b.pdf c.docx --output-dir ~/clean
metaclean scrub --recursive ~/Pictures/export
metaclean verify photo.cleaned.jpg
metaclean --dry-run scrub photo.jpg
metaclean --json inspect photo.jpg
metaclean completions bash
```

Global flags: `--json` `--verbose` `--quiet` `--config` `--dry-run` `--help` `--version`

## Config (XDG)

`~/.config/metaclean/config.toml`:

```toml
prefer_exiftool = true      # allow exiftool for formats without a built-in cleaner
prefer_mat2 = true          # allow mat2 for formats without a built-in cleaner
default_suffix = ".cleaned"
keep_color_profile = true
keep_orientation = true
max_size_mb = 1024
```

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

## Disclaimer

Removing metadata reduces what a file reveals; it does not make a file anonymous. Pixels, audio,
document text, writing style, compression fingerprints and anything visible in the content can
still identify you, and copies of the original may exist elsewhere (backups, cloud sync, the
`--in-place` backup directory). Deleting the original does not reliably erase it from SSDs or
copy-on-write file systems.
