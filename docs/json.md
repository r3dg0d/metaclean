# metaclean JSON interface (for UIs and scripts)

Every command below is non-interactive. With `--json`, stdout carries exactly
one complete JSON document; human text and logs go to stderr. If a command
fails before it can produce its document (bad config, unknown policy, usage
error), stdout carries an error document instead:

```json
{ "schema_version": 1, "error": { "code": "error", "message": "unknown policy \"nope\" (available: …)" } }
```

Consumers must ignore fields they do not know. Fields are only added within a
`schema_version`; anything else bumps it.

| Widget need | Command | Document |
|---|---|---|
| File previews info, detected metadata categories, thumbnails | `metaclean --json inspect [-r] [-p POLICY] FILES…` | inspect, `schema_version` 2 |
| Selectable policies | `metaclean --json policies` | policies, `schema_version` 1 |
| What each format supports | `metaclean --json formats` | formats, `schema_version` 1 |
| Plan (what would change) | `metaclean --json --dry-run scrub [-p POLICY] [--output-dir DIR] FILES…` | scrub, `schema_version` 1 |
| Clean, output location, before/after, verification | `metaclean --json scrub [-p POLICY] [--output-dir DIR \| -o FILE \| --in-place] FILES…` | scrub, `schema_version` 1 |
| Progress | add `--progress` to `inspect`, `scrub` or `verify` | JSON lines on **stderr** |
| Verification results (suite format) | `metaclean --json verify [-r] [-p POLICY] FILES…` | `privsec.report/v1` |
| Before/after of two files | `metaclean --json diff ORIGINAL CLEANED` | diff, `schema_version` 1 |
| Backups | `metaclean --json backups list [--verify]` | backups list, `schema_version` 1 |
| Restore | `metaclean --json [--dry-run] backups restore ID [--to PATH]` | restore, `schema_version` 1 |
| Retention | `metaclean --json backups prune [--keep N] [--older-than-days D] [--yes]` | prune, `schema_version` 1 |

Exit codes: `0` success / clean · `1` error or a file failed · `2` usage
error (clap) · `3` metadata remains, content differs (`diff`), restore
refused, or prune needs `--yes` · `4` unsupported file(s) present · `130`
cancelled.

## Shared shapes

**MetaField** — `{ "key": "Author", "value": "Jane Example", "category": "author" }`.
Categories: `gps`, `timestamp`, `camera`, `author`, `software`, `thumbnail`,
`xmp`, `exif`, `id3`, `pdf`, `document`, `identifier`, `comment`, `text`,
`embedded` (trailing data, private frames), `meta` (other), plus the policy
categories `color_profile` and `orientation`, and `content` (document content
metaclean reports but never removes).

**Disposition** of a category under the selected policy: `remove`, `keep`
(kept by policy) or `content` (never removed).

**Thumbnail** —
```json
{ "location": "EXIF IFD1 thumbnail", "format": "jpeg", "bytes": 5120,
  "width": 160, "height": 120, "removed_by_scrub": true }
```
`format`, `width`, `height` are `null` when they cannot be read cheaply from
headers. Sources: JPEG (JFIF, JFXX, EXIF IFD1, Photoshop APP13 resources,
MPF secondary images), PNG `eXIf`, WebP `EXIF`, MP3 ID3 `APIC`, PDF page
`/Thumb`, OOXML `docProps/thumbnail.*`. GIF has no thumbnail container.

**Selected policy** (in inspect/scrub/verify/diff) —
```json
{ "name": "share-online", "keep_color_profile": true, "keep_orientation": true,
  "overrides": ["--strip-orientation"] }
```

**MediaInfo** — `{ "mime": "image/png", "width": 2, "height": 2, "pages": null, "frames": null }`.

## inspect (`schema_version` 2)

```json
{
  "schema_version": 2, "tool": "metaclean", "version": "0.2.0",
  "policy": { …selected policy… },
  "summary": { "files": 1, "inspected": 1, "unsupported": 0, "failed": 0,
               "with_removable_metadata": 1, "with_thumbnails": 0 },
  "files": [{
    "path": "a.png", "status": "inspected", "error": null,
    "kind": "png", "tool": "builtin", "size": 120, "sha256": "…",
    "media": { …MediaInfo… },
    "categories": [ { "category": "author", "disposition": "remove", "count": 1 } ],
    "fields": [ …MetaField… ],
    "thumbnails": [ …Thumbnail… ],
    "plan": { "would_remove": 1, "would_keep": 1, "content": 0 }
  }]
}
```
`status` is `inspected`, `unsupported` (no inspector; `error` says why) or
`failed`. `inspect` shows metadata **values** (it is what the user asked for).

## scrub (`schema_version` 1)

Top level: `schema_version`, `tool`, `version`, `dry_run`, `policy`,
`output_dir` (or `null`), `summary` (`cleaned`, `partially_cleaned`,
`unchanged`, `unsupported`, `failed`, `cancelled`, `planned`), `results[]`.

Each result:

| field | meaning |
|---|---|
| `source`, `kind`, `tool` | input path, detected format, `builtin`/`mat2`/`exiftool` |
| `outcome` | `cleaned`, `partially_cleaned`, `unchanged`, `unsupported`, `failed`, `cancelled`; `null` under `--dry-run` |
| `output` | path written (output location), or `null` if nothing was written |
| `backup`, `backup_id` | `--in-place` backup path and id for `backups restore` |
| `found` / `remaining` / `kept` | MetaFields before; removable after (under dry-run: would be removed); kept by policy or content |
| `categories[]` | before/after table: `{ category, disposition, before, after }`, `after` is `null` when nothing was written |
| `thumbnails[]` | thumbnails found in the source |
| `verification` | see below |
| `source_sha256`, `output_sha256` | hashes of input and written output |
| `actions[]`, `error`, `verified`, `dry_run`, `in_place` | as before |

`verification`:
```json
{ "method": "builtin_rescan", "rescanned": true,
  "integrity": { "check": "image_decode", "passed": true },
  "content": { "method": "decoded_pixels", "result": "identical", "detail": "…" },
  "remaining": 0, "thumbnails_remaining": 0 }
```
`method`: `builtin_rescan`, `external_rescan` (exiftool re-read a mat2/exiftool
result) or `none` (not verified → outcome is at best `partially_cleaned`).
`integrity.check`: `image_decode`, `pdf_parse`, `package_parse`, `tag_layout`.
`content.method`: `decoded_pixels` (JPEG/PNG/WebP), `decoded_frames` (GIF),
`audio_bytes` (MP3), `page_content_streams` (PDF), `package_entries` (OOXML);
`result`: `identical`, `differs` (the file then fails and nothing is
written), `not_checked`.

## Progress (`--progress`)

One line per file on stderr, as each file finishes:
```json
{"schema_version":1,"event":"progress","command":"scrub","index":2,"total":5,"path":"b.jpg","status":"cleaned"}
```
`status` is the outcome (`planned` under dry-run) for scrub, the inspect
status for inspect, and the verify file status for verify.

## verify (`privsec.report/v1`)

Standard envelope (see privsec-tools `docs/schema/privsec-report-v1.md`) with
`operation.kind = "verify"`, one `checks[]` entry per file
(`name: "verify:<path>"`, `completed`/`skipped` for unsupported/`failed`), and
findings:

| id | severity | status | meaning |
|---|---|---|---|
| `metadata.remaining.<category>` | attention_recommended | observed | removable fields present (evidence lists field names) |
| `metadata.embedded_thumbnail` | attention_recommended | observed | thumbnails/previews present |
| `metadata.kept.<category>` | informational | observed | kept by the policy |
| `content.present` | informational | observed | document content metaclean never removes |
| `metadata.none_removable` | informational | observed | nothing removable found |
| `format.unsupported` | attention_recommended | unavailable | no inspector → state unknown |
| `file.unreadable` | attention_recommended | unavailable | could not read/parse |

Every finding also carries `path` (extension field); key findings by
`id` + `path`. Confidence is `high` for the built-in parsers and `medium`
when exiftool was used. Metadata **values are omitted** unless
`--show-values` is given. `state`: `succeeded` (all files inspected),
`partial`, `unavailable` (all unsupported) or `failed`. Additive extension
fields: `policy` and `files[]` = `{ path, status (clean | metadata_remaining |
unsupported | failed), kind, tool, remaining, kept, content, thumbnails,
categories[] }`.

## diff (`schema_version` 1)

```json
{ "schema_version": 1, "tool": "metaclean", "version": "0.2.0", "policy": {…},
  "original": { "path", "kind", "tool", "size", "sha256", "media", "fields", "thumbnails": [] },
  "cleaned":  { …same… },
  "same_kind": true, "identical_files": false,
  "categories": [ { "category", "disposition", "before", "after" } ],
  "removed": [MetaField], "added": [MetaField], "unchanged": [MetaField],
  "remaining_removable": 0,
  "content": { "method": "decoded_pixels", "result": "identical", "detail": "…" } }
```
Exit 3 when the kinds differ or `content.result` is `differs`.

## policies (`schema_version` 1)

```json
{ "schema_version": 1, "default": "share-online",
  "toggles": [ { "key": "keep_color_profile", "category": "color_profile",
                 "description": "…", "formats": ["jpeg","png","webp","gif"] },
               { "key": "keep_orientation", "category": "orientation", "description": "…", "formats": ["jpeg"] } ],
  "policies": [ { "name": "share-online", "description": "…", "source": "builtin",
                  "keep_color_profile": true, "keep_orientation": true }, … ],
  "legacy_overrides": [] }
```

## formats (`schema_version` 1)

`formats[]` = `{ kind, mime, builtin, removes, keeps, keepable[],
integrity_check, content_check, thumbnail_inspection }`, plus
`external: { allowed_by_config, exiftool, mat2 }` (whether the binaries are
on `PATH`).

## backups

`backups list` (`schema_version` 1):
```json
{ "schema_version": 1, "backup_dir": "…/metaclean/backups",
  "retention": { "keep_count": 50, "max_age_days": 90 }, "verified": true,
  "backups": [ { "id": "p.jpg.20261203T190232.r6Xmzn.bak", "path": "…", "size": 120,
                 "created_at": "2026-12-03T19:02:32Z", "legacy": false,
                 "original_path": "/…/p.jpg", "original_sha256": "…", "cleaned_sha256": "…",
                 "record_error": null, "integrity": "ok", "original_state": "cleaned_output" } ] }
```
Newest first. `integrity` (`ok`, `mismatch`, `unknown`) and `original_state`
(`cleaned_output` = restore can replace it, `restored`, `modified`,
`missing`, `not_a_regular_file`, `unknown`) are `null` without `--verify`.
Exit 3 if any backup is corrupt or has an unreadable record.

`backups restore`:
```json
{ "schema_version": 1, "id": "…", "target": "/…/p.jpg",
  "outcome": "restored", "replaced_cleaned_output": true, "verified": true, "detail": "…" }
```
`outcome`: `restored`, `already_restored`, `refused` (exit 3: would clobber,
checksum mismatch, legacy backup without `--to`), `planned` (`--dry-run`).

`backups prune`:
```json
{ "schema_version": 1, "retention": {…}, "status": "planned",
  "candidates": [ …entries… ], "deleted": [], "kept": 3 }
```
Without `--yes` (or with `--dry-run`) nothing is deleted, `status` is
`planned` and the exit code is 3 when there are candidates.

## Persisted files

Backup records `<id>.json` (mode 0600 in a 0700 directory) carry
`schema_version` 1: `original_path`, `original_sha256`, `original_size`,
`original_mode`, `cleaned_sha256`, `created_at`, `tool_version`. Newer
versions are refused with a message; backups without a record (metaclean
0.1) are listed as `legacy`.
