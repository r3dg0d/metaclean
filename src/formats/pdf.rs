//! PDF metadata removal with lopdf.
//!
//! Removes the document Info dictionary, every XMP metadata stream
//! (`/Type /Metadata`) and the references to them, application private data
//! (`/PieceInfo`, `/LastModified`), page thumbnails (`/Thumb`: pre-rendered
//! previews that viewers regenerate, and which can show content from before an
//! edit), and the trailer `/ID`. Objects that become
//! unreferenced are pruned so the data is really gone from the file (lopdf
//! would otherwise write orphaned objects back out), and the file is
//! rewritten from scratch, which drops incremental-update history.
//!
//! Not removed (document content): annotations, form field values,
//! embedded files, JavaScript, and text in page content streams. They are
//! reported by `scan` so users can decide.

use super::{MetaField, Policy, Thumbnail};
use anyhow::{bail, Context, Result};
use lopdf::{Document, Object, ObjectId};

fn load(data: &[u8]) -> Result<Document> {
    let doc = Document::load_mem(data).context("failed to parse PDF")?;
    if doc.is_encrypted() {
        bail!(
            "encrypted PDFs are not supported (metadata may be encrypted and cannot be verified)"
        );
    }
    Ok(doc)
}

fn obj_str(o: &Object) -> String {
    match o {
        Object::String(b, _) => String::from_utf8_lossy(b).into_owned(),
        Object::Name(n) => String::from_utf8_lossy(n).into_owned(),
        Object::Integer(i) => i.to_string(),
        Object::Real(r) => r.to_string(),
        Object::Boolean(b) => b.to_string(),
        Object::Reference(r) => format!("{} {} R", r.0, r.1),
        other => format!("{other:?}").chars().take(120).collect(),
    }
}

fn is_metadata_stream(o: &Object) -> bool {
    match o {
        Object::Stream(s) => s
            .dict
            .get(b"Type")
            .and_then(Object::as_name)
            .is_ok_and(|n| n == b"Metadata"),
        _ => false,
    }
}

fn info_category(key: &str) -> &'static str {
    match key.to_ascii_lowercase().as_str() {
        "author" | "creator" => "author",
        "producer" => "software",
        "title" | "subject" | "keywords" => "document",
        "creationdate" | "moddate" => "timestamp",
        _ => "pdf",
    }
}

pub fn scan(data: &[u8]) -> Result<Vec<MetaField>> {
    let doc = load(data)?;
    let mut out = Vec::new();
    let f = |k: &str, v: String, c: &str| MetaField {
        key: k.into(),
        value: v,
        category: c.into(),
    };
    if let Ok(info) = doc.trailer.get(b"Info") {
        let dict = match info {
            Object::Reference(id) => doc.get_dictionary(*id).ok(),
            Object::Dictionary(d) => Some(d),
            _ => None,
        };
        match dict {
            Some(d) => {
                for (k, v) in d.iter() {
                    let key = String::from_utf8_lossy(k).into_owned();
                    out.push(f(&key, obj_str(v), info_category(&key)));
                }
                if d.is_empty() {
                    out.push(f("Info", "empty Info dictionary".into(), "pdf"));
                }
            }
            None => out.push(f("Info", "Info entry present".into(), "pdf")),
        }
    }
    if doc.trailer.get(b"ID").is_ok() {
        out.push(f(
            "ID",
            "document identifier in trailer".into(),
            "identifier",
        ));
    }
    let mut annots = 0usize;
    let mut thumbs = 0usize;
    for o in doc.objects.values() {
        if is_metadata_stream(o) {
            let len = if let Object::Stream(s) = o {
                s.content.len()
            } else {
                0
            };
            out.push(f("XMP", format!("{len} bytes"), "xmp"));
            continue;
        }
        let dict = match o {
            Object::Dictionary(d) => d,
            Object::Stream(s) => &s.dict,
            _ => continue,
        };
        if dict.get(b"PieceInfo").is_ok() {
            out.push(f(
                "PieceInfo",
                "application private data".into(),
                "software",
            ));
        }
        if dict.get(b"LastModified").is_ok() {
            out.push(f(
                "LastModified",
                "object modification time".into(),
                "timestamp",
            ));
        }
        if dict.get(b"Annots").is_ok() {
            annots += 1;
        }
        if dict.get(b"Thumb").is_ok() {
            thumbs += 1;
        }
        match dict.get(b"Type").and_then(Object::as_name) {
            Ok(b"EmbeddedFile") => out.push(f(
                "EmbeddedFile",
                "attached file (content, not removed)".into(),
                "content",
            )),
            Ok(b"Filespec") => {}
            _ => {}
        }
        if dict.get(b"JS").is_ok() {
            out.push(f(
                "JavaScript",
                "script action (content, not removed)".into(),
                "content",
            ));
        }
    }
    if thumbs > 0 {
        out.push(f(
            "Thumb",
            format!("{thumbs} page thumbnail image(s)"),
            "thumbnail",
        ));
    }
    if annots > 0 {
        out.push(f(
            "Annotations",
            format!("{annots} page(s) with annotations (content, not removed)"),
            "content",
        ));
    }
    Ok(out)
}

/// Page thumbnails (`/Thumb` image streams on page objects).
pub fn thumbnails(data: &[u8]) -> Result<Vec<Thumbnail>> {
    let doc = load(data)?;
    let mut out = Vec::new();
    for (n, page_id) in doc.get_pages() {
        let Ok(page) = doc.get_dictionary(page_id) else {
            continue;
        };
        let Ok(t) = page.get(b"Thumb") else { continue };
        let stream = match t {
            Object::Reference(id) => doc.get_object(*id).ok().and_then(|o| o.as_stream().ok()),
            Object::Stream(s) => Some(s),
            _ => None,
        };
        let num = |k: &[u8]| {
            stream
                .and_then(|s| s.dict.get(k).ok())
                .and_then(|v| v.as_i64().ok())
                .and_then(|v| u32::try_from(v).ok())
        };
        out.push(Thumbnail {
            location: format!("page {n} /Thumb"),
            format: Some("pdf-image".into()),
            bytes: stream.map(|s| s.content.len() as u64).unwrap_or(0),
            width: num(b"Width"),
            height: num(b"Height"),
            removed_by_scrub: true,
        });
    }
    Ok(out)
}

/// Content stream bytes of every page, in page order.
pub fn page_contents(data: &[u8]) -> Result<Vec<Vec<u8>>> {
    let doc = load(data)?;
    Ok(doc
        .get_pages()
        .values()
        .map(|id| doc.get_page_content(*id))
        .collect())
}

/// Number of pages, for display.
pub fn page_count(data: &[u8]) -> Option<usize> {
    load(data).ok().map(|d| d.get_pages().len())
}

pub fn strip(data: &[u8], _policy: &Policy) -> Result<(Vec<u8>, Vec<String>)> {
    let mut doc = load(data)?;
    let mut actions = Vec::new();

    if let Ok(Object::Reference(id)) = doc.trailer.get(b"Info") {
        let id: ObjectId = *id;
        doc.objects.remove(&id);
    }
    if doc.trailer.remove(b"Info").is_some() {
        actions.push("removed document Info dictionary".into());
    }
    if doc.trailer.remove(b"ID").is_some() {
        actions.push("removed trailer document ID".into());
    }

    let meta_ids: Vec<ObjectId> = doc
        .objects
        .iter()
        .filter(|(_, o)| is_metadata_stream(o))
        .map(|(id, _)| *id)
        .collect();
    for id in &meta_ids {
        doc.objects.remove(id);
    }
    if !meta_ids.is_empty() {
        actions.push(format!("removed {} XMP metadata stream(s)", meta_ids.len()));
    }

    let mut private = 0usize;
    let mut thumbs = 0usize;
    for o in doc.objects.values_mut() {
        let dict = match o {
            Object::Dictionary(d) => d,
            Object::Stream(s) => &mut s.dict,
            _ => continue,
        };
        if let Ok(Object::Reference(r)) = dict.get(b"Metadata") {
            if meta_ids.contains(r) {
                dict.remove(b"Metadata");
            }
        }
        if dict.get(b"Metadata").is_ok_and(is_metadata_stream) {
            dict.remove(b"Metadata");
        }
        if dict.remove(b"PieceInfo").is_some() {
            private += 1;
        }
        if dict.remove(b"LastModified").is_some() {
            private += 1;
        }
        if dict.remove(b"Thumb").is_some() {
            thumbs += 1;
        }
    }
    if thumbs > 0 {
        actions.push(format!("removed {thumbs} page thumbnail(s)"));
    }
    if private > 0 {
        actions.push(format!("removed {private} PieceInfo/LastModified entries"));
    }
    let pruned = doc.prune_objects();
    if !pruned.is_empty() {
        actions.push(format!("pruned {} unreferenced object(s)", pruned.len()));
    }
    let mut out = Vec::with_capacity(data.len());
    doc.save_to(&mut out).context("write PDF")?;
    actions.push("rewrote file without incremental-update history".into());
    Ok((out, actions))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use lopdf::{dictionary, Stream};

    pub(crate) fn sample() -> Vec<u8> {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let content = doc.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf 72 712 Td (Visible text) Tj ET".to_vec(),
        ));
        let thumb = doc.add_object(Stream::new(
            dictionary! { "Width" => 2, "Height" => 3, "BitsPerComponent" => 8, "ColorSpace" => "DeviceRGB" },
            b"OLDPREVIEWPIXELS-OLDPREVIEW".to_vec(),
        ));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => content,
            "PieceInfo" => dictionary! { "App" => "private" },
            "Thumb" => thumb,
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            }),
        );
        let xmp = doc.add_object(Stream::new(
            dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
            b"<x:xmpmeta>Alice Author</x:xmpmeta>".to_vec(),
        ));
        let catalog = doc.add_object(
            dictionary! { "Type" => "Catalog", "Pages" => pages_id, "Metadata" => xmp },
        );
        let info = doc.add_object(dictionary! {
            "Author" => Object::string_literal("Alice Author"),
            "Producer" => Object::string_literal("SecretWriter 1.0"),
        });
        doc.trailer.set("Root", catalog);
        doc.trailer.set("Info", info);
        doc.trailer.set(
            "ID",
            vec![Object::string_literal("abc"), Object::string_literal("abc")],
        );
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    #[test]
    fn removes_info_xmp_private_and_bytes_are_gone() {
        let src = sample();
        let before = scan(&src).unwrap();
        assert!(before.iter().any(|f| f.key == "Author"));
        assert!(before.iter().any(|f| f.key == "XMP"));
        assert!(before.iter().any(|f| f.key == "PieceInfo"));
        assert!(before.iter().any(|f| f.key == "Thumb"));
        let t = thumbnails(&src).unwrap();
        assert_eq!(t.len(), 1);
        assert_eq!((t[0].width, t[0].height), (Some(2), Some(3)));
        let (out, actions) = strip(&src, &Policy::default()).unwrap();
        assert!(scan(&out).unwrap().is_empty(), "{:?}", scan(&out).unwrap());
        assert!(actions.iter().any(|a| a.contains("Info")));
        // The literal values must not survive anywhere in the file.
        let hay = String::from_utf8_lossy(&out);
        assert!(!hay.contains("Alice Author"));
        assert!(!hay.contains("SecretWriter"));
        assert!(!hay.contains("OLDPREVIEW"), "page thumbnail must be gone");
        assert!(thumbnails(&out).unwrap().is_empty());
        // Visible content is untouched.
        let doc = Document::load_mem(&out).unwrap();
        assert_eq!(doc.get_pages().len(), 1);
        let text = doc.extract_text(&[1]).unwrap_or_default();
        assert!(text.contains("Visible text") || out.windows(12).any(|w| w == b"Visible text"));
    }

    /// RUSTSEC-2026-0187: deeply nested objects overflowed the stack in
    /// lopdf < 0.42. A hostile PDF must now be an error, not a crash.
    #[test]
    fn deeply_nested_objects_do_not_crash() {
        let depth = 200_000;
        let mut body = String::from("%PDF-1.4\n1 0 obj\n");
        body.push_str(&"[".repeat(depth));
        body.push_str(&"]".repeat(depth));
        body.push_str("\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n");
        let r = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || scan(body.as_bytes()).is_err())
            .unwrap()
            .join();
        assert!(r.is_ok(), "parser must not overflow the stack");
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(scan(b"%PDF-1.4\nnot really").is_err());
        assert!(strip(b"hello", &Policy::default()).is_err());
    }
}
