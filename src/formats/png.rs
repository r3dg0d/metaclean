//! Lossless PNG metadata stripping at the chunk level.
//!
//! Removed: tEXt, zTXt, iTXt, eXIf, tIME, and unknown ancillary chunks.
//! Kept: critical chunks, transparency/physical-size/animation chunks, and
//! colour chunks (iCCP, sRGB, gAMA, cHRM, cICP, mDCV, cLLI) when
//! `policy.keep_color_profile`.

use super::{MetaField, Policy, Thumbnail};
use anyhow::{bail, Result};

const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";

const COLOR: &[&[u8; 4]] = &[
    b"iCCP", b"sRGB", b"gAMA", b"cHRM", b"cICP", b"mDCV", b"cLLI", b"sBIT",
];
/// Ancillary chunks that affect rendering and carry no personal data.
const SAFE: &[&[u8; 4]] = &[
    b"tRNS", b"pHYs", b"bKGD", b"acTL", b"fcTL", b"fdAT", b"sPLT", b"hIST",
];

struct Chunk<'a> {
    kind: [u8; 4],
    data: &'a [u8],
    raw: &'a [u8],
}

fn chunks(data: &[u8]) -> Result<Vec<Chunk<'_>>> {
    if !data.starts_with(SIG) {
        bail!("not a PNG (bad signature)");
    }
    let mut pos = SIG.len();
    let mut out = Vec::new();
    loop {
        if pos + 12 > data.len() {
            bail!("PNG truncated at offset {pos}");
        }
        let len = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        if len > 0x7FFF_FFFF || pos + 12 + len > data.len() {
            bail!("PNG chunk at offset {pos} has invalid length {len}");
        }
        let kind: [u8; 4] = data[pos + 4..pos + 8].try_into().unwrap();
        if !kind.iter().all(u8::is_ascii_alphabetic) {
            bail!("PNG chunk at offset {pos} has an invalid type");
        }
        let end = pos + 12 + len;
        out.push(Chunk {
            kind,
            data: &data[pos + 8..pos + 8 + len],
            raw: &data[pos..end],
        });
        pos = end;
        if &kind == b"IEND" {
            break;
        }
    }
    if pos < data.len() {
        out.push(Chunk {
            kind: *b"\0\0\0\0",
            data: &data[pos..],
            raw: &data[pos..],
        });
    }
    Ok(out)
}

fn critical(kind: &[u8; 4]) -> bool {
    kind[0].is_ascii_uppercase()
}

fn text_key(data: &[u8]) -> String {
    let end = data
        .iter()
        .position(|b| *b == 0)
        .unwrap_or(data.len())
        .min(79);
    String::from_utf8_lossy(&data[..end]).into_owned()
}

pub fn scan(data: &[u8]) -> Result<Vec<MetaField>> {
    let mut out = Vec::new();
    for c in chunks(data)? {
        let name = String::from_utf8_lossy(&c.kind).into_owned();
        let f = |key: String, value: String, cat: &str| MetaField {
            key,
            value,
            category: cat.into(),
        };
        match &c.kind {
            b"\0\0\0\0" => out.push(f(
                "Trailing data".into(),
                format!("{} bytes after IEND", c.data.len()),
                "embedded",
            )),
            b"tEXt" | b"zTXt" | b"iTXt" => {
                let key = text_key(c.data);
                let cat = super::categorize(&key);
                let value = if &c.kind == b"tEXt" {
                    String::from_utf8_lossy(&c.data[key.len().min(c.data.len())..])
                        .trim_matches('\0')
                        .chars()
                        .take(200)
                        .collect()
                } else {
                    format!("{} bytes ({name})", c.data.len())
                };
                out.push(f(key, value, if cat == "meta" { "text" } else { &cat }));
            }
            b"eXIf" => out.push(f("eXIf".into(), format!("{} bytes", c.data.len()), "exif")),
            b"tIME" => out.push(f(
                "tIME".into(),
                "last-modification time".into(),
                "timestamp",
            )),
            k if COLOR.contains(&k) => {
                out.push(f(name, format!("{} bytes", c.data.len()), "color_profile"))
            }
            k if critical(k) || SAFE.contains(&k) => {}
            _ => out.push(f(
                name,
                format!("{} bytes (unknown ancillary)", c.data.len()),
                "meta",
            )),
        }
    }
    Ok(out)
}

/// EXIF thumbnails inside an eXIf chunk.
pub fn thumbnails(data: &[u8]) -> Result<Vec<Thumbnail>> {
    Ok(chunks(data)?
        .iter()
        .filter(|c| &c.kind == b"eXIf")
        .filter_map(|c| super::thumbs::exif_ifd1(c.data, "eXIf chunk EXIF IFD1 thumbnail"))
        .collect())
}

pub fn strip(data: &[u8], policy: &Policy) -> Result<(Vec<u8>, Vec<String>)> {
    let mut out = SIG.to_vec();
    let mut removed = std::collections::BTreeMap::<String, usize>::new();
    let mut trailing = 0;
    for c in chunks(data)? {
        let keep = match &c.kind {
            b"\0\0\0\0" => {
                trailing = c.data.len();
                false
            }
            k if critical(k) || SAFE.contains(&k) => true,
            k if COLOR.contains(&k) => policy.keep_color_profile,
            _ => false,
        };
        if keep {
            out.extend_from_slice(c.raw);
        } else if trailing == 0 {
            *removed
                .entry(String::from_utf8_lossy(&c.kind).into_owned())
                .or_default() += 1;
        }
    }
    let mut actions: Vec<String> = removed
        .into_iter()
        .map(|(k, n)| format!("removed {n} {k} chunk(s)"))
        .collect();
    if trailing > 0 {
        actions.push(format!(
            "removed {trailing} bytes of trailing data after IEND"
        ));
    }
    Ok((out, actions))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut v = (data.len() as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(data);
        let mut h = crc32(kind);
        h = crc32_update(h, data);
        v.extend_from_slice(&(!h).to_be_bytes());
        v
    }

    fn crc32(b: &[u8]) -> u32 {
        crc32_update(0xFFFF_FFFF, b)
    }
    fn crc32_update(mut c: u32, b: &[u8]) -> u32 {
        for &x in b {
            c ^= x as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        c
    }

    pub(crate) fn sample_with_metadata() -> Vec<u8> {
        let img = image::RgbaImage::from_fn(4, 4, |x, y| {
            image::Rgba([x as u8 * 60, y as u8 * 60, 7, 200])
        });
        let mut base = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut base),
            image::ImageFormat::Png,
        )
        .unwrap();
        // Insert after IHDR (8 sig + 25 IHDR)
        let mut out = base[..33].to_vec();
        out.extend(chunk(b"tEXt", b"Author\0Alice Example"));
        out.extend(chunk(b"tIME", &[7, 0xE9, 1, 2, 3, 4, 5]));
        out.extend(chunk(b"gAMA", &45455u32.to_be_bytes()));
        out.extend(chunk(b"eXIf", b"MM\0*\0\0\0\x08\0\0\0\0\0\0"));
        out.extend(chunk(b"prVt", b"vendor-private"));
        out.extend_from_slice(&base[33..]);
        out.extend_from_slice(b"appended");
        out
    }

    #[test]
    fn strips_text_time_exif_unknown_and_trailing_losslessly() {
        let src = sample_with_metadata();
        let before = scan(&src).unwrap();
        assert!(before
            .iter()
            .any(|f| f.key == "Author" && f.value == "Alice Example"));
        assert!(before.iter().any(|f| f.key == "Trailing data"));
        let (out, actions) = strip(&src, &Policy::default()).unwrap();
        let after = scan(&out).unwrap();
        assert!(
            after.iter().all(|f| f.category == "color_profile"),
            "{after:?}"
        );
        assert!(actions.iter().any(|a| a.contains("tEXt")));
        let a = image::load_from_memory(&src).unwrap().to_rgba8();
        let b = image::load_from_memory(&out).unwrap().to_rgba8();
        assert_eq!(a, b);

        let (strict, _) = strip(
            &src,
            &Policy {
                keep_color_profile: false,
                keep_orientation: false,
            },
        )
        .unwrap();
        assert!(scan(&strict).unwrap().is_empty());
    }

    #[test]
    fn rejects_malformed() {
        assert!(scan(b"\x89PNG\r\n\x1a\n\0\0\0\x05IHDR").is_err());
        assert!(scan(b"GIF89a").is_err());
        let mut huge = SIG.to_vec();
        huge.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
        huge.extend_from_slice(b"IDAT\0\0\0\0");
        assert!(scan(&huge).is_err());
    }
}
