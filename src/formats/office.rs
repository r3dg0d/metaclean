//! OOXML (docx/xlsx/pptx) metadata removal.
//!
//! The package is rebuilt entry by entry in memory, never extracted to disk.
//! Removed: core properties (author, dates, revision…), extended
//! properties (application, company, template, editing time…), custom
//! properties, the embedded first-page thumbnail (plus its relationship), and
//! per-entry ZIP timestamps/extra fields/archive comment.
//!
//! Not removed (document content): comments, tracked-change authors
//! (`people.xml`), revision-save IDs. `scan` reports them as `content`.
//!
//! Safety limits guard against ZIP bombs and hostile names.

use super::{MetaField, Policy, Thumbnail};
use anyhow::{bail, Context, Result};
use std::collections::HashSet;
use std::io::{Cursor, Read, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const CORE: &str = "docProps/core.xml";
const APP: &str = "docProps/app.xml";
const CUSTOM: &str = "docProps/custom.xml";

pub const MAX_ENTRIES: usize = 20_000;
pub const MAX_TOTAL_UNCOMPRESSED: u64 = 1 << 30;
pub const MAX_RATIO: u64 = 200;

const CORE_STUB: &[u8] = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:dcmitype="http://purl.org/dc/dcmitype/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"></cp:coreProperties>"#;
const APP_STUB: &[u8] = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"></Properties>"#;
const CUSTOM_STUB: &[u8] = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"></Properties>"#;

struct Entry {
    name: String,
    stored: bool,
    data: Vec<u8>,
}

fn safe_name(n: &str) -> bool {
    !n.is_empty()
        && !n.starts_with('/')
        && !n.contains('\\')
        && !n.contains('\0')
        && n.split('/').all(|seg| seg != ".." && seg != ".")
}

/// Read every entry with hard limits on count, size and compression ratio.
fn read_all(data: &[u8]) -> Result<Vec<Entry>> {
    let mut zip = ZipArchive::new(Cursor::new(data)).context("not a valid OOXML/ZIP package")?;
    if zip.len() > MAX_ENTRIES {
        bail!("package has {} entries (limit {MAX_ENTRIES})", zip.len());
    }
    let mut seen = HashSet::new();
    let mut total = 0u64;
    let mut out = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        let f = zip.by_index(i)?;
        let name = f
            .name()
            .context("package entry has an invalid name")?
            .to_string();
        if !safe_name(&name) {
            bail!("package entry has an unsafe name: {name:?}");
        }
        if !seen.insert(name.to_ascii_lowercase()) {
            bail!("package has duplicate entry {name:?}");
        }
        if f.encrypted() {
            bail!("encrypted package entries are not supported");
        }
        let stored = f.compression() == CompressionMethod::Stored;
        let compressed = f.compressed_size().max(1);
        let remaining = MAX_TOTAL_UNCOMPRESSED - total;
        let mut buf = Vec::new();
        // Never trust the declared size: cap the actual read.
        f.take(remaining + 1).read_to_end(&mut buf)?;
        let n = buf.len() as u64;
        if n > remaining {
            bail!(
                "package expands beyond {} MiB; refusing (possible ZIP bomb)",
                MAX_TOTAL_UNCOMPRESSED >> 20
            );
        }
        if n > 1 << 20 && n / compressed > MAX_RATIO {
            bail!("entry {name:?} has a compression ratio above {MAX_RATIO}:1; refusing (possible ZIP bomb)");
        }
        total += n;
        out.push(Entry {
            name,
            stored,
            data: buf,
        });
    }
    Ok(out)
}

/// Entries that carry document content (everything except package
/// metadata, the thumbnail and the relationship/content-type indexes that
/// may lose a thumbnail reference), as (name, bytes).
pub fn content_entries(data: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    Ok(read_all(data)?
        .into_iter()
        .filter(|e| {
            !matches!(e.name.as_str(), CORE | APP | CUSTOM)
                && !is_thumbnail(&e.name)
                && !e.name.ends_with(".rels")
                && e.name != "[Content_Types].xml"
        })
        .map(|e| (e.name, e.data))
        .collect())
}

fn is_thumbnail(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with("docprops/thumbnail")
}

fn tag_values(xml: &str, out: &mut Vec<MetaField>, source: &str) {
    // Element-level scan: every leaf element with text becomes a field.
    let mut rest = xml;
    while let Some(lt) = rest.find('<') {
        rest = &rest[lt + 1..];
        if rest.starts_with('/') || rest.starts_with('?') || rest.starts_with('!') {
            continue;
        }
        let Some(gt) = rest.find('>') else { break };
        let tag_full = &rest[..gt];
        if tag_full.ends_with('/') {
            continue;
        }
        let tag = tag_full.split_whitespace().next().unwrap_or("");
        let body = &rest[gt + 1..];
        let Some(end) = body.find('<') else { break };
        let text = body[..end].trim();
        if !text.is_empty() && body[end..].starts_with(&format!("</{tag}>")) {
            let cat = super::categorize(tag);
            out.push(MetaField {
                key: format!("{source}:{tag}"),
                value: text.chars().take(200).collect(),
                category: if cat == "meta" {
                    "document".into()
                } else {
                    cat
                },
            });
        }
    }
}

fn custom_property_names(xml: &str, out: &mut Vec<MetaField>) {
    for part in xml.split("<property").skip(1) {
        let name = part
            .split("name=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("?");
        out.push(MetaField {
            key: format!("{CUSTOM}:{name}"),
            value: "custom property".into(),
            category: "document".into(),
        });
    }
}

pub fn scan(data: &[u8]) -> Result<Vec<MetaField>> {
    let entries = read_all(data)?;
    let mut out = Vec::new();
    for e in &entries {
        let lname = e.name.to_ascii_lowercase();
        match e.name.as_str() {
            CORE | APP => tag_values(&String::from_utf8_lossy(&e.data), &mut out, &e.name),
            CUSTOM => custom_property_names(&String::from_utf8_lossy(&e.data), &mut out),
            n if is_thumbnail(n) => out.push(MetaField {
                key: n.into(),
                value: format!("{} bytes (first-page preview image)", e.data.len()),
                category: "thumbnail".into(),
            }),
            _ if lname.ends_with("/people.xml")
                || lname.ends_with("/comments.xml")
                || lname.contains("/comments/") =>
            {
                out.push(MetaField {
                    key: e.name.clone(),
                    value: "names of reviewers/commenters (content, not removed)".into(),
                    category: "content".into(),
                })
            }
            _ => {}
        }
    }
    // Stub-only core/app/custom produce no fields; anything left is real.
    Ok(out)
}

/// The package thumbnail (`docProps/thumbnail.*`).
pub fn thumbnails(data: &[u8]) -> Result<Vec<Thumbnail>> {
    Ok(read_all(data)?
        .iter()
        .filter(|e| is_thumbnail(&e.name))
        .map(|e| {
            let (f, w, h) = super::thumbs::image_dims(&e.data);
            let ext = e.name.rsplit('.').next().map(|x| x.to_ascii_lowercase());
            Thumbnail {
                location: e.name.clone(),
                format: f.or(ext),
                bytes: e.data.len() as u64,
                width: w,
                height: h,
                removed_by_scrub: true,
            }
        })
        .collect())
}

/// Drop `<Relationship …>` / `<Override …>` elements pointing at removed parts.
fn drop_refs(xml: &str, removed: &[String]) -> (String, usize) {
    let mut out = String::with_capacity(xml.len());
    let mut n = 0;
    let mut rest = xml;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.find('>').map(|e| e + 1).unwrap_or(rest.len());
        let el = &rest[..end];
        let is_ref = (el.starts_with("<Relationship ") || el.starts_with("<Override "))
            && removed
                .iter()
                .any(|r| el.contains(&format!("\"{r}\"")) || el.contains(&format!("\"/{r}\"")));
        if is_ref {
            n += 1;
        } else {
            out.push_str(el);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    (out, n)
}

pub fn strip(data: &[u8], _policy: &Policy) -> Result<(Vec<u8>, Vec<String>)> {
    let entries = read_all(data)?;
    let mut actions = Vec::new();
    let removed: Vec<String> = entries
        .iter()
        .filter(|e| is_thumbnail(&e.name))
        .map(|e| e.name.clone())
        .collect();

    let mut buf = Cursor::new(Vec::with_capacity(data.len()));
    {
        let mut w = ZipWriter::new(&mut buf);
        for e in &entries {
            if removed.contains(&e.name) {
                actions.push(format!("removed {}", e.name));
                continue;
            }
            let (bytes, what): (std::borrow::Cow<[u8]>, Option<&str>) = match e.name.as_str() {
                CORE => (CORE_STUB.into(), Some("cleared core properties")),
                APP => (APP_STUB.into(), Some("cleared extended properties")),
                CUSTOM => (CUSTOM_STUB.into(), Some("cleared custom properties")),
                n if !removed.is_empty()
                    && (n.ends_with(".rels") || n == "[Content_Types].xml") =>
                {
                    let (x, k) = drop_refs(&String::from_utf8_lossy(&e.data), &removed);
                    if k > 0 {
                        (x.into_bytes().into(), None)
                    } else {
                        (e.data.as_slice().into(), None)
                    }
                }
                _ => (e.data.as_slice().into(), None),
            };
            if let Some(w) = what {
                actions.push(w.to_string());
            }
            let opts = SimpleFileOptions::default()
                .compression_method(if e.stored {
                    CompressionMethod::Stored
                } else {
                    CompressionMethod::Deflated
                })
                .last_modified_time(zip::DateTime::default());
            w.start_file(e.name.as_str(), opts)?;
            w.write_all(&bytes)?;
        }
        w.finish()?;
    }
    actions.push("normalised ZIP entry timestamps and dropped extra fields/comment".into());
    Ok((buf.into_inner(), actions))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample() -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut w = ZipWriter::new(&mut buf);
            let o = SimpleFileOptions::default();
            let files: &[(&str, &[u8])] = &[
                ("[Content_Types].xml", br#"<Types><Override PartName="/docProps/thumbnail.jpeg" ContentType="image/jpeg"/><Override PartName="/word/document.xml" ContentType="x"/></Types>"#),
                ("_rels/.rels", br#"<Relationships><Relationship Id="rId1" Type="t" Target="word/document.xml"/><Relationship Id="rId2" Type="thumb" Target="docProps/thumbnail.jpeg"/></Relationships>"#),
                ("word/document.xml", b"<w:document><w:t>Visible body text</w:t></w:document>"),
                (CORE, b"<cp:coreProperties><dc:creator>Alice</dc:creator><cp:lastModifiedBy>Bob</cp:lastModifiedBy><dcterms:created>2020-01-01</dcterms:created></cp:coreProperties>"),
                (APP, b"<Properties><Company>Acme Corp</Company><TotalTime>42</TotalTime></Properties>"),
                (CUSTOM, br#"<Properties><property fmtid="x" pid="2" name="ClientName"><vt:lpwstr>Secret</vt:lpwstr></property></Properties>"#),
                ("docProps/thumbnail.jpeg", b"\xFF\xD8preview"),
            ];
            for (n, d) in files {
                w.start_file(*n, o).unwrap();
                w.write_all(d).unwrap();
            }
            w.set_comment("archive comment").unwrap();
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn clears_properties_thumbnail_and_refs_keeps_body() {
        let src = sample();
        let before = scan(&src).unwrap();
        for k in ["dc:creator", "Company", "ClientName", "thumbnail"] {
            assert!(
                before.iter().any(|f| f.key.contains(k)),
                "missing {k}: {before:?}"
            );
        }
        let (out, actions) = strip(&src, &Policy::default()).unwrap();
        assert!(scan(&out).unwrap().is_empty(), "{:?}", scan(&out).unwrap());
        assert!(actions.iter().any(|a| a.contains("thumbnail")));
        let entries = read_all(&out).unwrap();
        let get = |n: &str| {
            String::from_utf8_lossy(&entries.iter().find(|e| e.name == n).unwrap().data)
                .into_owned()
        };
        assert!(get("word/document.xml").contains("Visible body text"));
        assert!(!get("_rels/.rels").contains("thumbnail"));
        assert!(get("_rels/.rels").contains("word/document.xml"));
        assert!(!get("[Content_Types].xml").contains("thumbnail"));
        let hay = String::from_utf8_lossy(&out);
        for s in ["Alice", "Acme", "Secret", "archive comment"] {
            assert!(!hay.contains(s), "{s} survived");
        }
    }

    #[test]
    fn reports_package_thumbnail() {
        let t = thumbnails(&sample()).unwrap();
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].location, "docProps/thumbnail.jpeg");
        let (out, _) = strip(&sample(), &Policy::default()).unwrap();
        assert!(thumbnails(&out).unwrap().is_empty());
    }

    #[test]
    fn rejects_traversal_and_bombs() {
        for bad in ["../evil.xml", "/abs.xml", "a\\b.xml", "a/./b"] {
            let mut buf = Cursor::new(Vec::new());
            {
                let mut w = ZipWriter::new(&mut buf);
                w.start_file(bad, SimpleFileOptions::default()).unwrap();
                w.write_all(b"x").unwrap();
                w.finish().unwrap();
            }
            assert!(scan(&buf.into_inner()).is_err(), "{bad} accepted");
        }
        let mut buf = Cursor::new(Vec::new());
        {
            let mut w = ZipWriter::new(&mut buf);
            let o = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            w.start_file("word/zeros.xml", o).unwrap();
            w.write_all(&vec![0u8; 8 << 20]).unwrap();
            w.finish().unwrap();
        }
        let err = scan(&buf.into_inner()).unwrap_err().to_string();
        assert!(err.contains("ZIP bomb"), "{err}");
    }
}
