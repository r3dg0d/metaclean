//! MP3 tag removal: ID3v2 (prepended, possibly several), APEv2, ID3v1 and
//! enhanced "TAG+" trailers. Audio frames are copied untouched.
//!
//! Not removed: the Xing/LAME info frame (part of the audio stream; it may
//! name the encoder version).

use super::{MetaField, Policy, Thumbnail};
use anyhow::{bail, Result};
use std::io::Cursor;

fn syncsafe(b: &[u8]) -> Option<usize> {
    if b.iter().any(|x| x & 0x80 != 0) {
        return None;
    }
    Some(((b[0] as usize) << 21) | ((b[1] as usize) << 14) | ((b[2] as usize) << 7) | b[3] as usize)
}

/// Length of an ID3v2 tag at the start of `d`, if any.
fn id3v2_len(d: &[u8]) -> Result<Option<usize>> {
    if d.len() < 10 || &d[0..3] != b"ID3" {
        return Ok(None);
    }
    let Some(size) = syncsafe(&d[6..10]) else {
        bail!("ID3v2 header has an invalid size");
    };
    let footer = if d[5] & 0x10 != 0 { 10 } else { 0 };
    let total = 10 + size + footer;
    if total > d.len() {
        bail!("ID3v2 tag size {total} exceeds file length");
    }
    Ok(Some(total))
}

#[derive(Default, Debug)]
struct Layout {
    /// Byte ranges of leading ID3v2 tags.
    v2: Vec<(usize, usize)>,
    audio_start: usize,
    audio_end: usize,
    ape: Option<usize>,
    v1: bool,
    v1_ext: bool,
}

fn layout(d: &[u8]) -> Result<Layout> {
    let mut l = Layout::default();
    let mut pos = 0;
    while let Some(n) = id3v2_len(&d[pos..])? {
        l.v2.push((pos, pos + n));
        pos += n;
        // Some encoders pad between tags with zeros.
        while pos < d.len() && d[pos] == 0 {
            pos += 1;
        }
    }
    l.audio_start = pos;
    let mut end = d.len();
    if end >= pos + 128 && &d[end - 128..end - 125] == b"TAG" {
        l.v1 = true;
        end -= 128;
        if end >= pos + 227 && &d[end - 227..end - 223] == b"TAG+" {
            l.v1_ext = true;
            end -= 227;
        }
    }
    if end >= pos + 32 && &d[end - 32..end - 24] == b"APETAGEX" {
        let f = &d[end - 32..end];
        let size = u32::from_le_bytes(f[12..16].try_into().unwrap()) as usize;
        let flags = u32::from_le_bytes(f[20..24].try_into().unwrap());
        let total = size + if flags & 0x8000_0000 != 0 { 32 } else { 0 };
        if total < 32 || total > end - pos {
            bail!("APEv2 tag size {total} is invalid");
        }
        l.ape = Some(total);
        end -= total;
    }
    l.audio_end = end;
    Ok(l)
}

/// Byte range of the audio stream (everything that is not a tag).
pub fn audio_range(d: &[u8]) -> Result<std::ops::Range<usize>> {
    let l = layout(d)?;
    Ok(l.audio_start..l.audio_end.max(l.audio_start))
}

pub fn scan(d: &[u8]) -> Result<Vec<MetaField>> {
    let l = layout(d)?;
    let mut out = Vec::new();
    for (s, e) in &l.v2 {
        match id3::Tag::read_from2(Cursor::new(&d[*s..*e])) {
            Ok(tag) => {
                for fr in tag.frames() {
                    let value: String = fr.content().to_string().chars().take(200).collect();
                    out.push(MetaField {
                        key: format!("ID3v2:{}", fr.id()),
                        category: match fr.id() {
                            "APIC" | "PIC" => "thumbnail".into(),
                            "TDRC" | "TYER" | "TDAT" | "TIME" | "TDEN" | "TDTG" => {
                                "timestamp".into()
                            }
                            "TPE1" | "TPE2" | "TCOM" | "TEXT" | "TOLY" | "TENC" => "author".into(),
                            "GEOB" | "PRIV" | "UFID" => "embedded".into(),
                            _ => "id3".into(),
                        },
                        value,
                    });
                }
                if tag.frames().next().is_none() {
                    out.push(MetaField {
                        key: "ID3v2".into(),
                        value: "empty tag".into(),
                        category: "id3".into(),
                    });
                }
            }
            Err(_) => out.push(MetaField {
                key: "ID3v2".into(),
                value: format!("{} bytes (unparseable)", e - s),
                category: "id3".into(),
            }),
        }
    }
    if let Some(n) = l.ape {
        out.push(MetaField {
            key: "APEv2".into(),
            value: format!("{n} bytes"),
            category: "id3".into(),
        });
    }
    if l.v1 {
        let t = &d[d.len() - 128..];
        let s = |r: std::ops::Range<usize>| {
            String::from_utf8_lossy(&t[r])
                .trim_matches(['\0', ' '])
                .to_string()
        };
        out.push(MetaField {
            key: "ID3v1".into(),
            value: format!(
                "title={:?} artist={:?} year={:?}",
                s(3..33),
                s(33..63),
                s(93..97)
            ),
            category: "id3".into(),
        });
    }
    if l.v1_ext {
        out.push(MetaField {
            key: "ID3v1 TAG+".into(),
            value: "enhanced tag".into(),
            category: "id3".into(),
        });
    }
    Ok(out)
}

/// Attached pictures (ID3v2 APIC frames: cover art and other images).
pub fn thumbnails(d: &[u8]) -> Result<Vec<Thumbnail>> {
    let l = layout(d)?;
    let mut out = Vec::new();
    for (s, e) in &l.v2 {
        let Ok(tag) = id3::Tag::read_from2(Cursor::new(&d[*s..*e])) else {
            continue;
        };
        for fr in tag.frames() {
            if let id3::Content::Picture(p) = fr.content() {
                let (f, w, h) = super::thumbs::image_dims(&p.data);
                out.push(Thumbnail {
                    location: format!("ID3v2 {} ({})", fr.id(), p.picture_type),
                    format: f.or_else(|| (!p.mime_type.is_empty()).then(|| p.mime_type.clone())),
                    bytes: p.data.len() as u64,
                    width: w,
                    height: h,
                    removed_by_scrub: true,
                });
            }
        }
    }
    Ok(out)
}

pub fn strip(d: &[u8], _policy: &Policy) -> Result<(Vec<u8>, Vec<String>)> {
    let l = layout(d)?;
    if l.audio_end <= l.audio_start {
        bail!("no audio data left after removing tags");
    }
    let mut actions = Vec::new();
    if !l.v2.is_empty() {
        actions.push(format!("removed {} ID3v2 tag(s)", l.v2.len()));
    }
    if let Some(n) = l.ape {
        actions.push(format!("removed APEv2 tag ({n} bytes)"));
    }
    if l.v1 {
        actions.push("removed ID3v1 tag".into());
    }
    if l.v1_ext {
        actions.push("removed ID3v1 enhanced (TAG+) tag".into());
    }
    Ok((d[l.audio_start..l.audio_end].to_vec(), actions))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use id3::TagLike;

    pub(crate) fn sample() -> Vec<u8> {
        let mut tag = id3::Tag::new();
        tag.set_title("Secret Demo");
        tag.set_artist("Alice");
        let mut v2 = Vec::new();
        tag.write_to(&mut v2, id3::Version::Id3v24).unwrap();
        // Fake MPEG audio frames (sync word + junk) — content is irrelevant
        // to tag handling and is checked for byte-exact preservation.
        let audio: Vec<u8> = (0..4000u32)
            .map(|i| if i % 417 == 0 { 0xFF } else { (i * 7) as u8 })
            .collect();
        let mut v1 = vec![0u8; 128];
        v1[..3].copy_from_slice(b"TAG");
        v1[3..9].copy_from_slice(b"Title1");
        let mut ape_footer = b"APETAGEX".to_vec();
        ape_footer.extend_from_slice(&2000u32.to_le_bytes()); // version
        ape_footer.extend_from_slice(&40u32.to_le_bytes()); // size incl. footer
        ape_footer.extend_from_slice(&0u32.to_le_bytes()); // items
        ape_footer.extend_from_slice(&0u32.to_le_bytes()); // flags (no header)
        ape_footer.extend_from_slice(&[0; 8]);
        let mut out = v2;
        out.extend_from_slice(&audio);
        out.extend_from_slice(&[0xAA; 8]); // APE items
        out.extend_from_slice(&ape_footer);
        out.extend_from_slice(&v1);
        out
    }

    #[test]
    fn removes_all_tag_kinds_and_keeps_audio_exact() {
        let src = sample();
        let before = scan(&src).unwrap();
        assert!(before
            .iter()
            .any(|f| f.key == "ID3v2:TIT2" && f.value == "Secret Demo"));
        assert!(before.iter().any(|f| f.key == "ID3v1"));
        assert!(before.iter().any(|f| f.key == "APEv2"));
        let (out, actions) = strip(&src, &Policy::default()).unwrap();
        assert_eq!(actions.len(), 3, "{actions:?}");
        assert!(scan(&out).unwrap().is_empty());
        assert_eq!(out.len(), 4000);
    }

    #[test]
    fn reports_attached_pictures() {
        let img = image::RgbImage::from_pixel(3, 5, image::Rgb([1, 2, 3]));
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let mut tag = id3::Tag::new();
        tag.add_frame(id3::frame::Picture {
            mime_type: "image/png".into(),
            picture_type: id3::frame::PictureType::CoverFront,
            description: String::new(),
            data: png.clone(),
        });
        let mut d = Vec::new();
        tag.write_to(&mut d, id3::Version::Id3v24).unwrap();
        d.extend_from_slice(&[0xAB; 600]);
        let t = thumbnails(&d).unwrap();
        assert_eq!(t.len(), 1);
        assert_eq!((t[0].width, t[0].height), (Some(3), Some(5)));
        assert_eq!(t[0].bytes, png.len() as u64);
        let (out, _) = strip(&d, &Policy::default()).unwrap();
        assert!(thumbnails(&out).unwrap().is_empty());
    }

    #[test]
    fn malformed_sizes_are_errors() {
        let mut bad = b"ID3\x04\x00\x00\x7f\x7f\x7f\x7f".to_vec();
        bad.extend_from_slice(&[0; 20]);
        assert!(scan(&bad).is_err());
        assert!(strip(b"ID3\x04\x00\x00\x00\x00\x00\x00", &Policy::default()).is_err());
    }
}
