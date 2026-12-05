//! Embedded thumbnail / preview inspection.
//!
//! Thumbnails are a classic leak: a preview rendered before an image was
//! cropped or a document was redacted can still show the original. This
//! module only *reports* them (location, format, size and dimensions where
//! they can be read cheaply from headers); scrubbing removes them for every
//! built-in format.

use super::{FileKind, Thumbnail};
use std::io::Cursor;

/// Width/height from an embedded image's header, without decoding pixels.
pub fn image_dims(data: &[u8]) -> (Option<String>, Option<u32>, Option<u32>) {
    let fmt = image::guess_format(data).ok();
    let name = fmt.map(|f| format!("{f:?}").to_ascii_lowercase());
    let dims = fmt.and_then(|f| {
        image::ImageReader::with_format(Cursor::new(data), f)
            .into_dimensions()
            .ok()
    });
    (name, dims.map(|d| d.0), dims.map(|d| d.1))
}

/// The IFD1 (thumbnail) JPEG of a TIFF/EXIF structure, if any.
pub fn exif_ifd1(tiff: &[u8], location: &str) -> Option<Thumbnail> {
    let exif = exif::Reader::new().read_raw(tiff.to_vec()).ok()?;
    let off = exif
        .get_field(exif::Tag::JPEGInterchangeFormat, exif::In::THUMBNAIL)?
        .value
        .get_uint(0)? as usize;
    let len = exif
        .get_field(exif::Tag::JPEGInterchangeFormatLength, exif::In::THUMBNAIL)
        .and_then(|f| f.value.get_uint(0))
        .unwrap_or(0) as usize;
    let bytes = exif.buf();
    let slice = bytes.get(off..off.checked_add(len)?).unwrap_or(&[]);
    let (format, width, height) = image_dims(slice);
    Some(Thumbnail {
        location: location.into(),
        format: format.or(Some("jpeg".into())),
        bytes: len as u64,
        width,
        height,
        removed_by_scrub: true,
    })
}

/// Thumbnails and previews embedded in `data`. Parse errors yield an empty
/// list (the metadata scan reports malformed files separately).
pub fn thumbnails(kind: FileKind, data: &[u8]) -> Vec<Thumbnail> {
    let r = match kind {
        FileKind::Jpeg => super::jpeg::thumbnails(data),
        FileKind::Png => super::png::thumbnails(data),
        FileKind::Webp => super::webp::thumbnails(data),
        FileKind::Mp3 => super::mp3::thumbnails(data),
        FileKind::Pdf => super::pdf::thumbnails(data),
        FileKind::Docx | FileKind::Xlsx | FileKind::Pptx => super::office::thumbnails(data),
        _ => Ok(vec![]),
    };
    r.unwrap_or_default()
}

/// Whether metaclean can look for thumbnails in this format.
pub fn supported(kind: FileKind) -> bool {
    matches!(
        kind,
        FileKind::Jpeg
            | FileKind::Png
            | FileKind::Webp
            | FileKind::Mp3
            | FileKind::Pdf
            | FileKind::Docx
            | FileKind::Xlsx
            | FileKind::Pptx
            | FileKind::Gif
    )
}
