//! Lossless WebP metadata stripping at the RIFF chunk level.
//!
//! Removed: EXIF and XMP chunks, unknown chunks. Kept: image data, alpha,
//! animation, and ICCP when `policy.keep_color_profile`. The VP8X feature
//! flags and RIFF size are rewritten to match.

use super::{MetaField, Policy, Thumbnail};
use anyhow::{bail, Result};

const FLAG_ICC: u8 = 0x20;
const FLAG_EXIF: u8 = 0x08;
const FLAG_XMP: u8 = 0x04;

struct Chunk<'a> {
    fourcc: [u8; 4],
    data: &'a [u8],
    /// Header + data + padding.
    raw: &'a [u8],
}

fn parse(data: &[u8]) -> Result<(Vec<Chunk<'_>>, usize)> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        bail!("not a WebP file");
    }
    let riff_len = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
    let end = 8usize
        .checked_add(riff_len)
        .filter(|e| *e <= data.len() && riff_len >= 4)
        .ok_or_else(|| anyhow::anyhow!("WebP RIFF size {riff_len} exceeds file length"))?;
    let mut pos = 12;
    let mut out = Vec::new();
    while pos < end {
        if pos + 8 > end {
            bail!("WebP chunk header truncated at offset {pos}");
        }
        let fourcc: [u8; 4] = data[pos..pos + 4].try_into().unwrap();
        let len = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let padded = len + (len & 1);
        if pos + 8 + padded > end {
            bail!("WebP chunk at offset {pos} has invalid length {len}");
        }
        out.push(Chunk {
            fourcc,
            data: &data[pos + 8..pos + 8 + len],
            raw: &data[pos..pos + 8 + padded],
        });
        pos += 8 + padded;
    }
    Ok((out, data.len() - end))
}

fn is_image(f: &[u8; 4]) -> bool {
    matches!(f, b"VP8 " | b"VP8L" | b"VP8X" | b"ALPH" | b"ANIM" | b"ANMF")
}

pub fn scan(data: &[u8]) -> Result<Vec<MetaField>> {
    let (chunks, trailing) = parse(data)?;
    let mut out = Vec::new();
    for c in chunks {
        let name = String::from_utf8_lossy(&c.fourcc).trim().to_string();
        let cat = match &c.fourcc {
            b"EXIF" => "exif",
            b"XMP " => "xmp",
            b"ICCP" => "color_profile",
            f if is_image(f) => continue,
            _ => "meta",
        };
        out.push(MetaField {
            key: name,
            value: format!("{} bytes", c.data.len()),
            category: cat.into(),
        });
    }
    if trailing > 0 {
        out.push(MetaField {
            key: "Trailing data".into(),
            value: format!("{trailing} bytes after RIFF"),
            category: "embedded".into(),
        });
    }
    Ok(out)
}

/// EXIF thumbnails inside the EXIF chunk.
pub fn thumbnails(data: &[u8]) -> Result<Vec<Thumbnail>> {
    let (chunks, _) = parse(data)?;
    Ok(chunks
        .iter()
        .filter(|c| &c.fourcc == b"EXIF")
        .filter_map(|c| {
            let tiff = c.data.strip_prefix(b"Exif\0\0").unwrap_or(c.data);
            super::thumbs::exif_ifd1(tiff, "EXIF chunk IFD1 thumbnail")
        })
        .collect())
}

pub fn strip(data: &[u8], policy: &Policy) -> Result<(Vec<u8>, Vec<String>)> {
    let (chunks, trailing) = parse(data)?;
    let mut body = Vec::with_capacity(data.len());
    let mut actions = Vec::new();
    let mut vp8x_at = None;
    let mut kept_icc = false;
    for c in chunks {
        let keep = match &c.fourcc {
            f if is_image(f) => true,
            b"ICCP" => policy.keep_color_profile,
            _ => false,
        };
        if keep {
            if &c.fourcc == b"VP8X" {
                if c.data.is_empty() {
                    bail!("WebP VP8X chunk is empty");
                }
                vp8x_at = Some(body.len() + 8);
            }
            kept_icc |= &c.fourcc == b"ICCP";
            body.extend_from_slice(c.raw);
        } else {
            actions.push(format!(
                "removed {} chunk ({} bytes)",
                String::from_utf8_lossy(&c.fourcc).trim(),
                c.data.len()
            ));
        }
    }
    if let Some(i) = vp8x_at {
        body[i] &= !(FLAG_EXIF | FLAG_XMP);
        if !kept_icc {
            body[i] &= !FLAG_ICC;
        }
    }
    if trailing > 0 {
        actions.push(format!("removed {trailing} bytes of trailing data"));
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&u32::try_from(body.len() + 4)?.to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&body);
    Ok((out, actions))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn chunk(f: &[u8; 4], d: &[u8]) -> Vec<u8> {
        let mut v = f.to_vec();
        v.extend_from_slice(&(d.len() as u32).to_le_bytes());
        v.extend_from_slice(d);
        if d.len() % 2 == 1 {
            v.push(0);
        }
        v
    }

    /// Lossless WebP from the `image` crate wrapped in an extended (VP8X)
    /// container carrying ICC, EXIF and XMP.
    pub(crate) fn sample() -> Vec<u8> {
        let img = image::RgbaImage::from_fn(4, 4, |x, y| {
            image::Rgba([x as u8 * 50, y as u8 * 50, 3, 255])
        });
        let mut simple = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut simple),
            image::ImageFormat::WebP,
        )
        .unwrap();
        let (chunks, _) = parse(&simple).unwrap();
        let vp8l = chunks
            .iter()
            .find(|c| &c.fourcc == b"VP8L")
            .unwrap()
            .raw
            .to_vec();
        let mut vp8x = vec![FLAG_ICC | FLAG_EXIF | FLAG_XMP, 0, 0, 0];
        vp8x.extend_from_slice(&[3, 0, 0, 3, 0, 0]); // 4x4 (minus one)
        let mut body = chunk(b"VP8X", &vp8x);
        body.extend(chunk(b"ICCP", b"icc-bytes"));
        body.extend(vp8l);
        body.extend(chunk(b"EXIF", b"MM\0*gps"));
        body.extend(chunk(b"XMP ", b"<xmp>alice</xmp>"));
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
        out.extend_from_slice(b"WEBP");
        out.extend(body);
        out
    }

    #[test]
    fn strips_exif_xmp_updates_flags_and_stays_decodable() {
        let src = sample();
        assert_eq!(scan(&src).unwrap().len(), 3);
        let (out, actions) = strip(&src, &Policy::default()).unwrap();
        assert_eq!(actions.len(), 2);
        let after = scan(&out).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].category, "color_profile");
        let (chunks, _) = parse(&out).unwrap();
        assert_eq!(chunks[0].data[0] & (FLAG_EXIF | FLAG_XMP), 0);
        assert_ne!(chunks[0].data[0] & FLAG_ICC, 0);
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
        assert_eq!(parse(&strict).unwrap().0[0].data[0] & FLAG_ICC, 0);
    }

    #[test]
    fn rejects_bad_sizes() {
        let mut src = sample();
        src[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(scan(&src).is_err());
        assert!(scan(b"RIFF\0\0\0\0WEBP").is_err());
    }
}
