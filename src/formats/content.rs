//! Format-specific content checks and cheap media facts.
//!
//! `compare` answers "did cleaning change what the file *shows* or *plays*?"
//! by comparing decoded pixels, audio bytes, page content streams or package
//! entries of the original and the cleaned output. It never modifies data.

use super::{gif, mp3, office, pdf, thumbs, FileKind};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentResult {
    /// The compared content is identical.
    Identical,
    /// The compared content differs.
    Differs,
    /// No comparison was possible (unsupported format or parse error).
    NotChecked,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContentCheck {
    /// What was compared: `decoded_pixels`, `decoded_frames`, `audio_bytes`,
    /// `page_content_streams`, `package_entries` or `none`.
    pub method: &'static str,
    pub result: ContentResult,
    pub detail: String,
}

fn check(method: &'static str, same: bool, detail: impl Into<String>) -> ContentCheck {
    ContentCheck {
        method,
        result: if same {
            ContentResult::Identical
        } else {
            ContentResult::Differs
        },
        detail: detail.into(),
    }
}

fn not_checked(method: &'static str, why: impl Into<String>) -> ContentCheck {
    ContentCheck {
        method,
        result: ContentResult::NotChecked,
        detail: why.into(),
    }
}

/// (RGBA pixels, delay as ms fraction, left, top) per frame.
type GifFrame = (Vec<u8>, (u32, u32), u32, u32);

fn gif_frames(d: &[u8]) -> anyhow::Result<Vec<GifFrame>> {
    use image::AnimationDecoder;
    let dec = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(d))?;
    let mut v = Vec::new();
    for f in dec.into_frames() {
        let f = f?;
        let delay = f.delay().numer_denom_ms();
        let (l, t) = (f.left(), f.top());
        v.push((f.into_buffer().into_raw(), delay, l, t));
    }
    Ok(v)
}

/// Compare the content of `before` and `after` (both of `kind`).
pub fn compare(kind: FileKind, before: &[u8], after: &[u8]) -> ContentCheck {
    match kind {
        FileKind::Jpeg | FileKind::Png | FileKind::Webp => {
            let fmt = match kind {
                FileKind::Jpeg => image::ImageFormat::Jpeg,
                FileKind::Png => image::ImageFormat::Png,
                _ => image::ImageFormat::WebP,
            };
            match (
                image::load_from_memory_with_format(before, fmt),
                image::load_from_memory_with_format(after, fmt),
            ) {
                (Ok(a), Ok(b)) => check(
                    "decoded_pixels",
                    a == b,
                    format!(
                        "{}x{} decoded pixels compared (colour profile and orientation are not applied by the decoder)",
                        a.width(),
                        a.height()
                    ),
                ),
                (Err(e), _) | (_, Err(e)) => not_checked("decoded_pixels", format!("decode failed: {e}")),
            }
        }
        FileKind::Gif => match (gif_frames(before), gif_frames(after)) {
            (Ok(a), Ok(b)) => check(
                "decoded_frames",
                a == b,
                format!("{} frame(s): pixels, delays and offsets compared", a.len()),
            ),
            (Err(e), _) | (_, Err(e)) => not_checked("decoded_frames", format!("decode failed: {e}")),
        },
        FileKind::Mp3 => match (mp3::audio_range(before), mp3::audio_range(after)) {
            (Ok(a), Ok(b)) => check(
                "audio_bytes",
                before[a.clone()] == after[b],
                format!("{} bytes of audio frames compared byte for byte", a.len()),
            ),
            (Err(e), _) | (_, Err(e)) => not_checked("audio_bytes", format!("{e:#}")),
        },
        FileKind::Pdf => match (pdf::page_contents(before), pdf::page_contents(after)) {
            (Ok(a), Ok(b)) => check(
                "page_content_streams",
                a == b,
                format!(
                    "{} page(s): decoded content streams compared (fonts/images referenced by pages are not compared)",
                    a.len()
                ),
            ),
            (Err(e), _) | (_, Err(e)) => not_checked("page_content_streams", format!("{e:#}")),
        },
        FileKind::Docx | FileKind::Xlsx | FileKind::Pptx => {
            match (office::content_entries(before), office::content_entries(after)) {
                (Ok(mut a), Ok(mut b)) => {
                    a.sort();
                    b.sort();
                    check(
                        "package_entries",
                        a == b,
                        format!(
                            "{} content part(s) compared byte for byte (package properties, thumbnail and relationship indexes excluded)",
                            a.len()
                        ),
                    )
                }
                (Err(e), _) | (_, Err(e)) => not_checked("package_entries", format!("{e:#}")),
            }
        }
        _ => not_checked("none", "no content comparison for this format"),
    }
}

/// Cheap facts for previews: MIME type, dimensions, pages, frames.
#[derive(Debug, Clone, Default, Serialize)]
pub struct MediaInfo {
    pub mime: Option<&'static str>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub pages: Option<usize>,
    pub frames: Option<usize>,
}

pub fn mime(kind: FileKind) -> Option<&'static str> {
    Some(match kind {
        FileKind::Jpeg => "image/jpeg",
        FileKind::Png => "image/png",
        FileKind::Webp => "image/webp",
        FileKind::Gif => "image/gif",
        FileKind::Heic => "image/heic",
        FileKind::Mp4 => "video/mp4",
        FileKind::Mov => "video/quicktime",
        FileKind::Mp3 => "audio/mpeg",
        FileKind::Flac => "audio/flac",
        FileKind::Wav => "audio/wav",
        FileKind::Pdf => "application/pdf",
        FileKind::Docx => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        FileKind::Xlsx => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        FileKind::Pptx => {
            "application/vnd.openxmlformats-officedocument.presentationml.presentation"
        }
        FileKind::Unknown => return None,
    })
}

pub fn media_info(kind: FileKind, data: &[u8]) -> MediaInfo {
    let mut m = MediaInfo {
        mime: mime(kind),
        ..Default::default()
    };
    match kind {
        FileKind::Jpeg | FileKind::Png | FileKind::Webp | FileKind::Gif => {
            let (_, w, h) = thumbs::image_dims(data);
            m.width = w;
            m.height = h;
            if kind == FileKind::Gif {
                m.frames = gif::frame_count(data).ok();
            }
        }
        FileKind::Pdf => m.pages = pdf::page_count(data),
        _ => {}
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::{jpeg, strip, Policy};

    #[test]
    fn every_builtin_strip_keeps_content_identical() {
        let samples: Vec<(FileKind, Vec<u8>)> = vec![
            (FileKind::Jpeg, jpeg::tests::sample_with_metadata(6)),
            (
                FileKind::Png,
                crate::formats::png::tests::sample_with_metadata(),
            ),
            (FileKind::Webp, crate::formats::webp::tests::sample()),
            (FileKind::Gif, crate::formats::gif::tests::sample()),
            (FileKind::Mp3, crate::formats::mp3::tests::sample()),
            (FileKind::Pdf, crate::formats::pdf::tests::sample()),
            (FileKind::Docx, crate::formats::office::tests::sample()),
        ];
        for (kind, src) in samples {
            let (out, _) = strip(kind, &src, &Policy::strict()).unwrap().unwrap();
            let c = compare(kind, &src, &out);
            assert_eq!(c.result, ContentResult::Identical, "{kind:?}: {c:?}");
        }
    }

    #[test]
    fn detects_changed_pixels_and_reports_media() {
        let a = jpeg::tests::sample_with_metadata(1);
        let other = image::RgbImage::from_pixel(8, 8, image::Rgb([255, 0, 0]));
        let mut b = Vec::new();
        other
            .write_to(&mut std::io::Cursor::new(&mut b), image::ImageFormat::Jpeg)
            .unwrap();
        assert_eq!(
            compare(FileKind::Jpeg, &a, &b).result,
            ContentResult::Differs
        );
        assert_eq!(
            compare(FileKind::Unknown, &a, &b).result,
            ContentResult::NotChecked
        );
        let m = media_info(FileKind::Jpeg, &a);
        assert_eq!((m.width, m.height), (Some(8), Some(8)));
        assert_eq!(
            media_info(FileKind::Gif, &crate::formats::gif::tests::sample()).frames,
            Some(2)
        );
        assert_eq!(
            media_info(FileKind::Pdf, &crate::formats::pdf::tests::sample()).pages,
            Some(1)
        );
    }
}
