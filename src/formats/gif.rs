//! Lossless GIF metadata stripping at the block level.
//!
//! A GIF is a header, a logical screen descriptor (+ optional global colour
//! table), then a sequence of extension blocks and image blocks, each made of
//! length-prefixed sub-blocks, ending with a trailer byte. Image descriptors,
//! colour tables and LZW data are copied byte for byte, so frames never
//! change.
//!
//! Removed: comment extensions, XMP (`XMP DataXMP`), ImageMagick 8BIM/IPTC
//! application extensions, unknown application/extension blocks, and data
//! after the trailer.
//! Kept: graphic control (frame timing/transparency), plain-text extensions
//! (rendered content), animation looping (`NETSCAPE2.0`, `ANIMEXTS1.0`), and
//! the ICC profile extension (`ICCRGBG1012`) when `policy.keep_color_profile`.

use super::{MetaField, Policy};
use anyhow::{bail, Result};

const EXT: u8 = 0x21;
const IMAGE: u8 = 0x2C;
const TRAILER: u8 = 0x3B;
const GCE: u8 = 0xF9;
const COMMENT: u8 = 0xFE;
const APPLICATION: u8 = 0xFF;
const PLAIN_TEXT: u8 = 0x01;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// Image data or rendering-relevant block: always kept.
    Keep,
    /// Content shown to viewers (plain-text extension): kept, reported.
    Content,
    ColorProfile,
    Comment,
    Xmp,
    Iptc,
    Unknown,
}

struct Block<'a> {
    class: Class,
    name: String,
    /// Payload bytes (sub-block data concatenated length).
    payload_len: usize,
    raw: &'a [u8],
    /// Comment text (first bytes) for display.
    text: Option<String>,
}

/// Skip a chain of sub-blocks starting at `pos`; returns the position after
/// the zero terminator and the total payload length.
fn sub_blocks(data: &[u8], mut pos: usize) -> Result<(usize, usize, Vec<u8>)> {
    let mut total = 0usize;
    let mut first = Vec::new();
    loop {
        let Some(&n) = data.get(pos) else {
            bail!("GIF truncated inside a data sub-block chain at offset {pos}");
        };
        pos += 1;
        if n == 0 {
            return Ok((pos, total, first));
        }
        let n = n as usize;
        if pos + n > data.len() {
            bail!("GIF sub-block at offset {pos} runs past the end of the file");
        }
        if first.len() < 256 {
            first.extend_from_slice(&data[pos..pos + n]);
        }
        total += n;
        pos += n;
    }
}

fn table_len(packed: u8) -> usize {
    if packed & 0x80 != 0 {
        3 * (1usize << ((packed & 0x07) + 1))
    } else {
        0
    }
}

/// Parse into (header incl. LSD and global colour table, blocks, trailing bytes).
fn parse(data: &[u8]) -> Result<(&[u8], Vec<Block<'_>>, usize)> {
    if data.len() < 13 || !(data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")) {
        bail!("not a GIF (bad signature)");
    }
    let head_end = 13 + table_len(data[10]);
    if head_end > data.len() {
        bail!("GIF global colour table is truncated");
    }
    let mut pos = head_end;
    let mut blocks = Vec::new();
    loop {
        let Some(&b) = data.get(pos) else {
            bail!("GIF ends without a trailer");
        };
        let start = pos;
        match b {
            TRAILER => {
                pos += 1;
                break;
            }
            IMAGE => {
                if pos + 10 > data.len() {
                    bail!("GIF image descriptor truncated at offset {pos}");
                }
                let lct = table_len(data[pos + 9]);
                pos += 10 + lct;
                // LZW minimum code size byte.
                if pos >= data.len() {
                    bail!("GIF image data truncated at offset {pos}");
                }
                pos += 1;
                let (end, len, _) = sub_blocks(data, pos)?;
                pos = end;
                blocks.push(Block {
                    class: Class::Keep,
                    name: "image".into(),
                    payload_len: len,
                    raw: &data[start..pos],
                    text: None,
                });
            }
            EXT => {
                let Some(&label) = data.get(pos + 1) else {
                    bail!("GIF extension truncated at offset {pos}");
                };
                let (end, len, first) = sub_blocks(data, pos + 2)?;
                pos = end;
                let (class, name, text) = match label {
                    GCE => (Class::Keep, "graphic control".to_string(), None),
                    PLAIN_TEXT => (Class::Content, "plain text extension".to_string(), None),
                    COMMENT => (
                        Class::Comment,
                        "Comment".to_string(),
                        Some(
                            String::from_utf8_lossy(&first)
                                .trim()
                                .chars()
                                .take(200)
                                .collect(),
                        ),
                    ),
                    APPLICATION => {
                        // The first sub-block of an application extension is
                        // the 11-byte identifier + authentication code.
                        let sb = data.get(start + 2).copied().unwrap_or(0) as usize;
                        let id = if sb == 11 && start + 3 + 11 <= data.len() {
                            String::from_utf8_lossy(&data[start + 3..start + 14]).into_owned()
                        } else {
                            String::new()
                        };
                        let class = match id.as_str() {
                            "NETSCAPE2.0" | "ANIMEXTS1.0" => Class::Keep,
                            "XMP DataXMP" => Class::Xmp,
                            "ICCRGBG1012" => Class::ColorProfile,
                            s if s.starts_with("MGK8BIM") || s.starts_with("MGKIPTC") => {
                                Class::Iptc
                            }
                            _ => Class::Unknown,
                        };
                        let name = if id.is_empty() {
                            "application extension".to_string()
                        } else {
                            format!("application extension {id}")
                        };
                        (class, name, None)
                    }
                    other => (Class::Unknown, format!("extension 0x{other:02X}"), None),
                };
                blocks.push(Block {
                    class,
                    name,
                    payload_len: len,
                    raw: &data[start..pos],
                    text,
                });
            }
            other => bail!("unexpected GIF block 0x{other:02X} at offset {pos}"),
        }
    }
    Ok((&data[..head_end], blocks, data.len() - pos))
}

/// Number of image frames.
pub fn frame_count(data: &[u8]) -> Result<usize> {
    let (_, blocks, _) = parse(data)?;
    Ok(blocks.iter().filter(|b| b.name == "image").count())
}

pub fn scan(data: &[u8]) -> Result<Vec<MetaField>> {
    let (_, blocks, trailing) = parse(data)?;
    let mut out = Vec::new();
    let f = |key: String, value: String, cat: &str| MetaField {
        key,
        value,
        category: cat.into(),
    };
    for b in blocks {
        let bytes = format!("{} bytes", b.payload_len);
        match b.class {
            Class::Keep => {}
            Class::Content => out.push(f(
                b.name,
                format!("{bytes} (rendered text, content — not removed)"),
                "content",
            )),
            Class::ColorProfile => out.push(f("ICC profile".into(), bytes, "color_profile")),
            Class::Comment => out.push(f(b.name, b.text.unwrap_or_default(), "comment")),
            Class::Xmp => out.push(f("XMP".into(), bytes, "xmp")),
            Class::Iptc => out.push(f(b.name, bytes, "author")),
            Class::Unknown => out.push(f(b.name, bytes, "meta")),
        }
    }
    if trailing > 0 {
        out.push(f(
            "Trailing data".into(),
            format!("{trailing} bytes after GIF trailer"),
            "embedded",
        ));
    }
    Ok(out)
}

pub fn strip(data: &[u8], policy: &Policy) -> Result<(Vec<u8>, Vec<String>)> {
    let (head, blocks, trailing) = parse(data)?;
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(head);
    let mut removed = std::collections::BTreeMap::<String, usize>::new();
    for b in blocks {
        let keep = match b.class {
            Class::Keep | Class::Content => true,
            Class::ColorProfile => policy.keep_color_profile,
            _ => false,
        };
        if keep {
            out.extend_from_slice(b.raw);
        } else {
            *removed.entry(b.name).or_default() += 1;
        }
    }
    out.push(TRAILER);
    let mut actions: Vec<String> = removed
        .into_iter()
        .map(|(k, n)| {
            if n > 1 {
                format!("removed {k} ({n} blocks)")
            } else {
                format!("removed {k}")
            }
        })
        .collect();
    if trailing > 0 {
        actions.push(format!(
            "removed {trailing} bytes of trailing data after the GIF trailer"
        ));
    }
    Ok((out, actions))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn ext(label: u8, chunks: &[&[u8]]) -> Vec<u8> {
        let mut v = vec![EXT, label];
        for c in chunks {
            v.push(c.len() as u8);
            v.extend_from_slice(c);
        }
        v.push(0);
        v
    }

    /// A real 2-frame animated GIF from the `image` crate with comment, XMP,
    /// ICC, IPTC and unknown extensions plus trailing bytes spliced in.
    pub(crate) fn sample() -> Vec<u8> {
        use image::codecs::gif::{GifEncoder, Repeat};
        use image::{Delay, Frame, RgbaImage};
        let mut base = Vec::new();
        {
            let mut enc = GifEncoder::new(&mut base);
            enc.set_repeat(Repeat::Infinite).unwrap();
            for k in 0..2u8 {
                let img = RgbaImage::from_fn(4, 4, |x, y| {
                    image::Rgba([x as u8 * 60, y as u8 * 60, k * 100, 255])
                });
                enc.encode_frame(Frame::from_parts(
                    img,
                    0,
                    0,
                    Delay::from_numer_denom_ms(100, 1),
                ))
                .unwrap();
            }
        }
        let (head, _, _) = parse(&base).unwrap();
        let head_len = head.len();
        let mut out = base[..head_len].to_vec();
        out.extend(ext(COMMENT, &[b"made by alice on laptop-01"]));
        // XMP with a (shortened) magic trailer: raw bytes as sub-blocks.
        out.extend(ext(
            APPLICATION,
            &[b"XMP DataXMP", b"<x:xmpmeta>bob</x:xmpmeta>"],
        ));
        out.extend(ext(APPLICATION, &[b"ICCRGBG1012", b"icc-profile-bytes"]));
        out.extend(ext(APPLICATION, &[b"MGK8BIM0000", b"8BIM-iptc"]));
        out.extend(ext(APPLICATION, &[b"VENDORX1.00", b"tracking-id-123"]));
        out.extend_from_slice(&base[head_len..]);
        out.extend_from_slice(b"APPENDED-SECRET");
        out
    }

    fn frames(data: &[u8]) -> Vec<Vec<u8>> {
        use image::AnimationDecoder;
        image::codecs::gif::GifDecoder::new(std::io::Cursor::new(data))
            .unwrap()
            .into_frames()
            .map(|f| f.unwrap().into_buffer().into_raw())
            .collect()
    }

    #[test]
    fn strips_metadata_keeps_frames_and_loop() {
        let src = sample();
        let before = scan(&src).unwrap();
        for c in [
            "comment",
            "xmp",
            "color_profile",
            "author",
            "meta",
            "embedded",
        ] {
            assert!(
                before.iter().any(|f| f.category == c),
                "missing {c}: {before:?}"
            );
        }
        let (out, actions) = strip(&src, &Policy::default()).unwrap();
        let after = scan(&out).unwrap();
        assert!(
            after.iter().all(|f| f.category == "color_profile"),
            "{after:?}"
        );
        assert!(actions.iter().any(|a| a.contains("Comment")));
        assert_eq!(frames(&src), frames(&out), "frames must be identical");
        assert_eq!(frames(&out).len(), 2);
        let hay = String::from_utf8_lossy(&out);
        for s in ["alice", "bob", "tracking-id", "APPENDED", "8BIM"] {
            assert!(!hay.contains(s), "{s} survived");
        }
        assert!(hay.contains("NETSCAPE2.0"), "loop extension must be kept");

        let (strict, _) = strip(&src, &Policy::strict()).unwrap();
        assert!(scan(&strict).unwrap().is_empty());
    }

    #[test]
    fn rejects_malformed() {
        assert!(scan(b"GIF89a").is_err());
        assert!(scan(b"PNG").is_err());
        let mut t = sample();
        let n = t.len();
        t.truncate(n - 40);
        assert!(scan(&t).is_err());
        // Sub-block length running past EOF.
        let mut bad = sample()[..13].to_vec();
        bad[10] = 0; // no global colour table
        bad.extend_from_slice(&[EXT, COMMENT, 200, b'x']);
        assert!(scan(&bad).is_err());
    }
}
