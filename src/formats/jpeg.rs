//! Lossless JPEG metadata stripping.
//!
//! Works at the marker-segment level: image data (DQT/DHT/SOF/SOS and the
//! entropy-coded scans) is copied byte for byte, so pixels never change.
//! Removed: EXIF/XMP (APP1), IPTC/Photoshop (APP13), MPF and other APPn,
//! COM, JFXX thumbnails, JFIF thumbnails, and data after EOI.
//! Kept: JFIF density, Adobe APP14 (needed to decode some colour spaces),
//! the ICC profile when `policy.keep_color_profile`, and the EXIF orientation
//! (as a minimal one-tag EXIF block) when `policy.keep_orientation`.

use super::{MetaField, Policy, Thumbnail};
use anyhow::{bail, Result};

const SOI: u8 = 0xD8;
const EOI: u8 = 0xD9;
const SOS: u8 = 0xDA;
const COM: u8 = 0xFE;
const APP0: u8 = 0xE0;
const APP1: u8 = 0xE1;
const APP2: u8 = 0xE2;
const APP13: u8 = 0xED;
const APP14: u8 = 0xEE;

const EXIF_ID: &[u8] = b"Exif\0\0";
const XMP_ID: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const XMP_EXT_ID: &[u8] = b"http://ns.adobe.com/xmp/extension/\0";
const ICC_ID: &[u8] = b"ICC_PROFILE\0";

struct Segment<'a> {
    marker: u8,
    /// Bytes after the 2-byte length field.
    payload: &'a [u8],
    /// Full segment including FF marker and length.
    raw: &'a [u8],
}

fn standalone(m: u8) -> bool {
    matches!(m, 0x01 | 0xD0..=0xD7 | SOI | EOI)
}

/// Read one length-prefixed segment at `pos` (which points at 0xFF).
fn read_segment(data: &[u8], mut pos: usize) -> Result<(Segment<'_>, usize)> {
    let start = pos;
    // Skip fill bytes.
    while pos + 1 < data.len() && data[pos] == 0xFF && data[pos + 1] == 0xFF {
        pos += 1;
    }
    if pos + 4 > data.len() || data[pos] != 0xFF {
        bail!("truncated or malformed JPEG marker at offset {start}");
    }
    let marker = data[pos + 1];
    let len = u16::from_be_bytes([data[pos + 2], data[pos + 3]]) as usize;
    if len < 2 || pos + 2 + len > data.len() {
        bail!("JPEG segment 0x{marker:02X} at offset {pos} has invalid length {len}");
    }
    let end = pos + 2 + len;
    Ok((
        Segment {
            marker,
            payload: &data[pos + 4..end],
            raw: &data[start..end],
        },
        end,
    ))
}

/// Find the end of an entropy-coded scan starting at `pos`: the offset of the
/// next real marker (not stuffed 0xFF00, not RSTn, not fill).
fn scan_end(data: &[u8], mut pos: usize) -> usize {
    while pos + 1 < data.len() {
        if data[pos] == 0xFF {
            let n = data[pos + 1];
            if n == 0x00 || (0xD0..=0xD7).contains(&n) {
                pos += 2;
                continue;
            }
            if n == 0xFF {
                pos += 1;
                continue;
            }
            return pos;
        }
        pos += 1;
    }
    data.len()
}

/// Walk all segments, calling `f` for each. Returns `(eoi_end, total_len)`.
fn walk<'a>(data: &'a [u8], mut f: impl FnMut(Walk<'a>) -> Result<()>) -> Result<usize> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != SOI {
        bail!("not a JPEG (missing SOI)");
    }
    let mut pos = 2;
    loop {
        if pos + 1 >= data.len() {
            bail!("JPEG ends without EOI");
        }
        if data[pos] != 0xFF {
            bail!("expected JPEG marker at offset {pos}");
        }
        let mut m = pos + 1;
        while m < data.len() && data[m] == 0xFF {
            m += 1;
        }
        if m >= data.len() {
            bail!("JPEG ends inside a marker");
        }
        let marker = data[m];
        if marker == EOI {
            f(Walk::Eoi)?;
            return Ok(m + 1);
        }
        if standalone(marker) {
            f(Walk::Raw(&data[pos..=m]))?;
            pos = m + 1;
            continue;
        }
        let (seg, end) = read_segment(data, pos)?;
        if seg.marker == SOS {
            let s_end = scan_end(data, end);
            f(Walk::Scan(seg.raw, &data[end..s_end]))?;
            pos = s_end;
        } else {
            f(Walk::Seg(seg))?;
            pos = end;
        }
    }
}

enum Walk<'a> {
    Seg(Segment<'a>),
    Scan(&'a [u8], &'a [u8]),
    Raw(&'a [u8]),
    Eoi,
}

fn exif_orientation(payload: &[u8]) -> Option<u16> {
    let tiff = payload.strip_prefix(EXIF_ID)?;
    let exif = exif::Reader::new().read_raw(tiff.to_vec()).ok()?;
    exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .and_then(|v| u16::try_from(v).ok())
        .filter(|v| (1..=8).contains(v))
}

fn exif_tag_names(payload: &[u8]) -> Vec<(String, String)> {
    let Some(tiff) = payload.strip_prefix(EXIF_ID) else {
        return vec![];
    };
    match exif::Reader::new().read_raw(tiff.to_vec()) {
        Ok(e) => e
            .fields()
            .map(|f| {
                (
                    f.tag.to_string(),
                    f.display_value().with_unit(&e).to_string(),
                )
            })
            .collect(),
        Err(_) => vec![("Exif".into(), "unparseable EXIF block".into())],
    }
}

/// Minimal big-endian EXIF block carrying only the Orientation tag.
fn orientation_only_exif(o: u16) -> Vec<u8> {
    let mut p = EXIF_ID.to_vec();
    p.extend_from_slice(b"MM\x00\x2a\x00\x00\x00\x08"); // TIFF header, IFD0 at 8
    p.extend_from_slice(&1u16.to_be_bytes()); // 1 entry
    p.extend_from_slice(&0x0112u16.to_be_bytes()); // Orientation
    p.extend_from_slice(&3u16.to_be_bytes()); // SHORT
    p.extend_from_slice(&1u32.to_be_bytes()); // count
    p.extend_from_slice(&o.to_be_bytes());
    p.extend_from_slice(&[0, 0]);
    p.extend_from_slice(&0u32.to_be_bytes()); // no next IFD
    let mut seg = vec![0xFF, APP1];
    seg.extend_from_slice(&((p.len() + 2) as u16).to_be_bytes());
    seg.extend_from_slice(&p);
    seg
}

fn jfif_has_thumbnail(payload: &[u8]) -> bool {
    payload.starts_with(b"JFIF\0") && payload.len() >= 14 && (payload[12] != 0 || payload[13] != 0)
}

/// JFIF APP0 with the thumbnail dimensions zeroed and pixel data dropped.
fn jfif_without_thumbnail(payload: &[u8]) -> Vec<u8> {
    let mut p = payload[..14].to_vec();
    p[12] = 0;
    p[13] = 0;
    let mut seg = vec![0xFF, APP0];
    seg.extend_from_slice(&((p.len() + 2) as u16).to_be_bytes());
    seg.extend_from_slice(&p);
    seg
}

fn field(key: impl Into<String>, value: impl Into<String>, category: &str) -> MetaField {
    MetaField {
        key: key.into(),
        value: value.into(),
        category: category.into(),
    }
}

/// List metadata present in a JPEG. Fields the policy allows to remain are
/// included with categories `orientation` / `color_profile` so callers can
/// tell them apart.
pub fn scan(data: &[u8]) -> Result<Vec<MetaField>> {
    let mut out = Vec::new();
    let eoi_end = walk(data, |w| {
        if let Walk::Seg(s) = w {
            let p = s.payload;
            match s.marker {
                APP0 if p.starts_with(b"JFXX\0") => {
                    out.push(field("JFXX", "embedded thumbnail", "thumbnail"))
                }
                APP0 if jfif_has_thumbnail(p) => out.push(field(
                    "JFIF thumbnail",
                    format!("{}x{}", p[12], p[13]),
                    "thumbnail",
                )),
                APP1 if p.starts_with(EXIF_ID) => {
                    for (k, v) in exif_tag_names(p) {
                        let cat = if k == "Orientation" {
                            "orientation".to_string()
                        } else {
                            super::categorize(&k)
                        };
                        out.push(field(k, v, &cat));
                    }
                }
                APP1 if p.starts_with(XMP_ID) || p.starts_with(XMP_EXT_ID) => {
                    out.push(field("XMP", format!("{} bytes", p.len()), "xmp"))
                }
                APP1 => out.push(field(
                    "APP1",
                    format!("{} bytes (unknown)", p.len()),
                    "meta",
                )),
                APP2 if p.starts_with(ICC_ID) => out.push(field(
                    "ICC_PROFILE",
                    format!("{} bytes", p.len()),
                    "color_profile",
                )),
                APP13 => out.push(field(
                    "IPTC/Photoshop (APP13)",
                    format!("{} bytes", p.len()),
                    "author",
                )),
                APP14 | APP0 => {}
                0xE2..=0xEF => out.push(field(
                    format!("APP{}", s.marker - APP0),
                    format!("{} bytes", p.len()),
                    "meta",
                )),
                COM => out.push(field(
                    "Comment",
                    String::from_utf8_lossy(p).trim().to_string(),
                    "comment",
                )),
                _ => {}
            }
        }
        Ok(())
    })?;
    if eoi_end < data.len() {
        out.push(field(
            "Trailing data",
            format!("{} bytes after end of image", data.len() - eoi_end),
            "embedded",
        ));
    }
    Ok(out)
}

/// Photoshop image resources (APP13) thumbnail blocks 0x0409 / 0x040C.
fn photoshop_thumbs(payload: &[u8], out: &mut Vec<Thumbnail>) {
    let Some(mut p) = payload.strip_prefix(b"Photoshop 3.0\0") else {
        return;
    };
    while p.len() >= 12 && p.starts_with(b"8BIM") {
        let id = u16::from_be_bytes([p[4], p[5]]);
        let name_len = p[6] as usize;
        let mut i = 6 + 1 + name_len;
        i += i & 1; // pad to even
        let Some(sz) = p.get(i..i + 4) else { return };
        let size = u32::from_be_bytes(sz.try_into().unwrap()) as usize;
        i += 4;
        let Some(d) = p.get(i..i.saturating_add(size)) else {
            return;
        };
        if (id == 0x0409 || id == 0x040C) && d.len() >= 28 {
            let w = u32::from_be_bytes(d[4..8].try_into().unwrap());
            let h = u32::from_be_bytes(d[8..12].try_into().unwrap());
            out.push(Thumbnail {
                location: format!("Photoshop APP13 resource 0x{id:04X}"),
                format: Some("jpeg".into()),
                bytes: (d.len() - 28) as u64,
                width: Some(w),
                height: Some(h),
                removed_by_scrub: true,
            });
        }
        i += size + (size & 1);
        if i > p.len() {
            return;
        }
        p = &p[i..];
    }
}

/// Embedded thumbnails/previews: JFIF/JFXX, EXIF IFD1, Photoshop, MPF.
pub fn thumbnails(data: &[u8]) -> Result<Vec<Thumbnail>> {
    let mut out = Vec::new();
    let mut mpf = false;
    let eoi_end = walk(data, |w| {
        if let Walk::Seg(s) = w {
            let p = s.payload;
            match s.marker {
                APP0 if jfif_has_thumbnail(p) => {
                    let (w, h) = (p[12] as u32, p[13] as u32);
                    out.push(Thumbnail {
                        location: "JFIF APP0 thumbnail".into(),
                        format: Some("rgb".into()),
                        bytes: (3 * w * h) as u64,
                        width: Some(w),
                        height: Some(h),
                        removed_by_scrub: true,
                    });
                }
                APP0 if p.starts_with(b"JFXX\0") && p.len() > 5 => {
                    let body = &p[6..];
                    let t = match p[5] {
                        0x10 => {
                            let (f, w, h) = super::thumbs::image_dims(body);
                            (f.or(Some("jpeg".into())), w, h)
                        }
                        0x11 => (
                            Some("palette".into()),
                            body.first().map(|v| *v as u32),
                            body.get(1).map(|v| *v as u32),
                        ),
                        _ => (
                            Some("rgb".into()),
                            body.first().map(|v| *v as u32),
                            body.get(1).map(|v| *v as u32),
                        ),
                    };
                    out.push(Thumbnail {
                        location: "JFXX APP0 thumbnail".into(),
                        format: t.0,
                        bytes: body.len() as u64,
                        width: t.1,
                        height: t.2,
                        removed_by_scrub: true,
                    });
                }
                APP1 if p.starts_with(EXIF_ID) => {
                    if let Some(t) =
                        super::thumbs::exif_ifd1(&p[EXIF_ID.len()..], "EXIF IFD1 thumbnail")
                    {
                        out.push(t);
                    }
                }
                APP2 if p.starts_with(b"MPF\0") => mpf = true,
                APP13 => photoshop_thumbs(p, &mut out),
                _ => {}
            }
        }
        Ok(())
    })?;
    if eoi_end < data.len() {
        let rest = &data[eoi_end..];
        let (f, w, h) = super::thumbs::image_dims(rest);
        if mpf || f.is_some() {
            out.push(Thumbnail {
                location: if mpf {
                    "MPF secondary image(s) after end of primary image".into()
                } else {
                    "image data after end of primary image".into()
                },
                format: f,
                bytes: rest.len() as u64,
                width: w,
                height: h,
                removed_by_scrub: true,
            });
        }
    }
    Ok(out)
}

pub fn strip(data: &[u8], policy: &Policy) -> Result<(Vec<u8>, Vec<String>)> {
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&[0xFF, SOI]);
    let mut actions = Vec::new();
    let mut orientation = None;
    let mut wrote_orientation = false;
    let mut removed = std::collections::BTreeMap::<String, usize>::new();
    let mut note = |what: &str| *removed.entry(what.to_string()).or_default() += 1;

    let eoi_end = walk(data, |w| {
        match w {
            Walk::Seg(s) => {
                let p = s.payload;
                match s.marker {
                    APP0 if p.starts_with(b"JFIF\0") => {
                        if jfif_has_thumbnail(p) {
                            out.extend_from_slice(&jfif_without_thumbnail(p));
                            note("JFIF thumbnail");
                        } else {
                            out.extend_from_slice(s.raw);
                        }
                    }
                    APP1 if p.starts_with(EXIF_ID) => {
                        if orientation.is_none() {
                            orientation = exif_orientation(p);
                        }
                        note("EXIF");
                    }
                    APP2 if p.starts_with(ICC_ID) && policy.keep_color_profile => {
                        out.extend_from_slice(s.raw)
                    }
                    APP14 => out.extend_from_slice(s.raw),
                    APP0..=0xEF => note(match s.marker {
                        APP1 => "XMP/APP1",
                        APP2 if p.starts_with(ICC_ID) => "ICC profile",
                        APP13 => "IPTC/Photoshop",
                        _ => "other APPn",
                    }),
                    COM => note("comment"),
                    _ => {
                        // Insert the orientation block right before the first
                        // non-APP segment so it sits in the header.
                        if policy.keep_orientation && !wrote_orientation {
                            if let Some(o) = orientation.filter(|o| *o != 1) {
                                out.extend_from_slice(&orientation_only_exif(o));
                            }
                            wrote_orientation = true;
                        }
                        out.extend_from_slice(s.raw);
                    }
                }
            }
            Walk::Scan(header, body) => {
                out.extend_from_slice(header);
                out.extend_from_slice(body);
            }
            Walk::Raw(r) => out.extend_from_slice(r),
            Walk::Eoi => out.extend_from_slice(&[0xFF, EOI]),
        }
        Ok(())
    })?;
    for (k, n) in removed {
        actions.push(if n > 1 {
            format!("removed {k} ({n} segments)")
        } else {
            format!("removed {k}")
        });
    }
    if eoi_end < data.len() {
        actions.push(format!(
            "removed {} bytes of trailing data after end of image",
            data.len() - eoi_end
        ));
    }
    if wrote_orientation && orientation.is_some_and(|o| o != 1) {
        actions.push("kept orientation as a minimal EXIF block".into());
    }
    Ok((out, actions))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn seg(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut v = vec![0xFF, marker];
        v.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        v.extend_from_slice(payload);
        v
    }

    /// A real 8x8 baseline JPEG produced by the `image` crate, with metadata
    /// segments spliced in after SOI.
    pub(crate) fn sample_with_metadata(orientation: u16) -> Vec<u8> {
        let img =
            image::RgbImage::from_fn(8, 8, |x, y| image::Rgb([x as u8 * 30, y as u8 * 30, 90]));
        let mut base = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut base),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
        let mut exif = orientation_only_exif(orientation)[4..].to_vec();
        // Extend with a GPS-ish make tag by building a 2-entry IFD instead.
        exif.truncate(EXIF_ID.len());
        exif.extend_from_slice(b"MM\x00\x2a\x00\x00\x00\x08");
        exif.extend_from_slice(&2u16.to_be_bytes());
        // Make (0x010F) ASCII "Cam\0" inline
        exif.extend_from_slice(&0x010Fu16.to_be_bytes());
        exif.extend_from_slice(&2u16.to_be_bytes());
        exif.extend_from_slice(&4u32.to_be_bytes());
        exif.extend_from_slice(b"Cam\0");
        exif.extend_from_slice(&0x0112u16.to_be_bytes());
        exif.extend_from_slice(&3u16.to_be_bytes());
        exif.extend_from_slice(&1u32.to_be_bytes());
        exif.extend_from_slice(&orientation.to_be_bytes());
        exif.extend_from_slice(&[0, 0]);
        exif.extend_from_slice(&0u32.to_be_bytes());

        let mut out = base[..2].to_vec();
        out.extend(seg(APP1, &exif));
        let mut xmp = XMP_ID.to_vec();
        xmp.extend_from_slice(b"<x:xmpmeta>secret</x:xmpmeta>");
        out.extend(seg(APP1, &xmp));
        let mut icc = ICC_ID.to_vec();
        icc.extend_from_slice(&[1, 1, 0, 0, 0, 0]);
        out.extend(seg(APP2, &icc));
        out.extend(seg(APP13, b"Photoshop 3.0\0IPTC"));
        out.extend(seg(COM, b"shot by alice"));
        out.extend_from_slice(&base[2..]);
        out.extend_from_slice(b"TRAILER-SECRET");
        out
    }

    fn cats(fields: &[MetaField]) -> Vec<String> {
        fields.iter().map(|f| f.category.clone()).collect()
    }

    #[test]
    fn strips_everything_but_kept_items_and_pixels_are_identical() {
        let src = sample_with_metadata(6);
        let before = scan(&src).unwrap();
        assert!(before.iter().any(|f| f.key == "Make"));
        assert!(before.iter().any(|f| f.key == "XMP"));
        assert!(before.iter().any(|f| f.category == "comment"));
        assert!(before.iter().any(|f| f.key == "Trailing data"));

        let (out, actions) = strip(&src, &Policy::default()).unwrap();
        let after = scan(&out).unwrap();
        let c = cats(&after);
        assert!(
            c.iter().all(|c| c == "orientation" || c == "color_profile"),
            "{after:?}"
        );
        assert!(after.iter().any(|f| f.key == "Orientation"));
        assert!(!actions.is_empty());

        let a = image::load_from_memory(&src).unwrap().to_rgb8();
        let b = image::load_from_memory(&out).unwrap().to_rgb8();
        assert_eq!(a, b, "pixel data must be byte-identical (lossless)");
        assert!(!out.windows(6).any(|w| w == b"secret"));
    }

    #[test]
    fn strict_policy_removes_orientation_and_icc() {
        let src = sample_with_metadata(6);
        let (out, _) = strip(
            &src,
            &Policy {
                keep_color_profile: false,
                keep_orientation: false,
            },
        )
        .unwrap();
        assert!(scan(&out).unwrap().is_empty());
    }

    #[test]
    fn orientation_one_is_not_rewritten() {
        let (out, _) = strip(&sample_with_metadata(1), &Policy::default()).unwrap();
        assert!(!scan(&out).unwrap().iter().any(|f| f.key == "Orientation"));
    }

    /// EXIF with an empty IFD0 and an IFD1 pointing at a real 4x2 JPEG.
    pub(crate) fn exif_with_thumbnail() -> Vec<u8> {
        let img = image::RgbImage::from_pixel(4, 2, image::Rgb([9, 9, 9]));
        let mut thumb = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut thumb),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
        let mut t = b"MM\x00\x2a\x00\x00\x00\x08".to_vec();
        t.extend_from_slice(&0u16.to_be_bytes()); // IFD0: no entries
        t.extend_from_slice(&14u32.to_be_bytes()); // next IFD at 14
        t.extend_from_slice(&2u16.to_be_bytes()); // IFD1: 2 entries
        let data_off = 14 + 2 + 2 * 12 + 4;
        for (tag, v) in [(0x0201u16, data_off as u32), (0x0202, thumb.len() as u32)] {
            t.extend_from_slice(&tag.to_be_bytes());
            t.extend_from_slice(&4u16.to_be_bytes()); // LONG
            t.extend_from_slice(&1u32.to_be_bytes());
            t.extend_from_slice(&v.to_be_bytes());
        }
        t.extend_from_slice(&0u32.to_be_bytes());
        t.extend_from_slice(&thumb);
        t
    }

    #[test]
    fn reports_exif_jfif_and_photoshop_thumbnails_and_strips_them() {
        let base = sample_with_metadata(1);
        let mut exif = EXIF_ID.to_vec();
        exif.extend(exif_with_thumbnail());
        let mut ps = b"Photoshop 3.0\0".to_vec();
        let mut res = vec![0u8; 28];
        res[4..8].copy_from_slice(&160u32.to_be_bytes());
        res[8..12].copy_from_slice(&120u32.to_be_bytes());
        res.extend_from_slice(b"jpegdata");
        ps.extend_from_slice(b"8BIM");
        ps.extend_from_slice(&0x040Cu16.to_be_bytes());
        ps.extend_from_slice(&[0, 0]); // empty name, padded
        ps.extend_from_slice(&(res.len() as u32).to_be_bytes());
        ps.extend_from_slice(&res);
        let mut jfif = b"JFIF\0\x01\x01\x00\x00\x01\x00\x01".to_vec();
        jfif.extend_from_slice(&[1, 1]);
        jfif.extend_from_slice(&[1, 2, 3]);
        let mut src = base[..2].to_vec();
        src.extend(seg(APP0, &jfif));
        src.extend(seg(APP1, &exif));
        src.extend(seg(APP13, &ps));
        src.extend_from_slice(&base[2..]);

        let t = thumbnails(&src).unwrap();
        let exif_t = t.iter().find(|t| t.location.contains("IFD1")).unwrap();
        assert_eq!((exif_t.width, exif_t.height), (Some(4), Some(2)));
        assert_eq!(exif_t.format.as_deref(), Some("jpeg"));
        let ps_t = t.iter().find(|t| t.location.contains("Photoshop")).unwrap();
        assert_eq!(
            (ps_t.width, ps_t.height, ps_t.bytes),
            (Some(160), Some(120), 8)
        );
        assert!(t.iter().any(|t| t.location.contains("JFIF")));
        let (out, _) = strip(&src, &Policy::default()).unwrap();
        assert!(thumbnails(&out).unwrap().is_empty());
    }

    #[test]
    fn rejects_malformed_input() {
        assert!(strip(b"not a jpeg", &Policy::default()).is_err());
        let mut truncated = sample_with_metadata(1);
        truncated.truncate(40);
        assert!(strip(&truncated, &Policy::default()).is_err());
        // Bogus segment length
        let bad = [0xFF, SOI, 0xFF, APP1, 0xFF, 0xFF, 0x00];
        assert!(scan(&bad).is_err());
    }
}
