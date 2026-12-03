pub mod content;
pub mod detect;
pub mod gif;
pub mod jpeg;
pub mod mp3;
pub mod office;
pub mod pdf;
pub mod png;
pub mod thumbs;
pub mod webp;

use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Jpeg,
    Png,
    Webp,
    Gif,
    Heic,
    Mp4,
    Mov,
    Mp3,
    Flac,
    Wav,
    Pdf,
    Docx,
    Xlsx,
    Pptx,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MetaField {
    pub key: String,
    pub value: String,
    pub category: String,
}

/// An embedded thumbnail or preview image found in a file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Thumbnail {
    /// Where it lives inside the file (segment, chunk, frame, page, entry).
    pub location: String,
    /// Image format if recognisable (`jpeg`, `png`, `rgb`, …).
    pub format: Option<String>,
    /// Size of the embedded data in bytes.
    pub bytes: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Whether `scrub` removes it (true for every built-in format).
    pub removed_by_scrub: bool,
}

/// What a scrub is allowed to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    /// Keep embedded ICC / colour-space information (rendering, not identity).
    pub keep_color_profile: bool,
    /// Keep JPEG EXIF orientation so images are not displayed rotated.
    pub keep_orientation: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            keep_color_profile: true,
            keep_orientation: true,
        }
    }
}

impl Policy {
    /// Keep nothing removable.
    #[cfg(test)]
    pub const fn strict() -> Self {
        Self {
            keep_color_profile: false,
            keep_orientation: false,
        }
    }

    /// Whether a residual field is allowed by this policy (or is document
    /// content metaclean never removes).
    pub fn permits(&self, f: &MetaField) -> bool {
        match f.category.as_str() {
            "color_profile" => self.keep_color_profile,
            "orientation" => self.keep_orientation,
            "content" => true,
            _ => false,
        }
    }
}

/// Map a metadata key to a coarse category for display.
pub fn categorize(key: &str) -> String {
    let l = key.to_ascii_lowercase();
    let c = if l.contains("gps") {
        "gps"
    } else if l.contains("date")
        || l.contains("time")
        || l.contains("created")
        || l.contains("modified")
    {
        "timestamp"
    } else if l.contains("make")
        || l.contains("model")
        || l.contains("lens")
        || l.contains("camera")
        || l.contains("serial")
    {
        "camera"
    } else if l.contains("author")
        || l.contains("artist")
        || l.contains("creator")
        || l.contains("copyright")
        || l.contains("company")
        || l.contains("owner")
        || l.contains("lastmodifiedby")
    {
        "author"
    } else if l.contains("software")
        || l.contains("producer")
        || l.contains("application")
        || l.contains("appversion")
    {
        "software"
    } else if l.contains("thumb") {
        "thumbnail"
    } else if l.contains("xmp") {
        "xmp"
    } else {
        "meta"
    };
    c.into()
}

/// Formats metaclean can scrub itself, losslessly and verifiably.
pub fn builtin_supported(kind: FileKind) -> bool {
    matches!(
        kind,
        FileKind::Jpeg
            | FileKind::Png
            | FileKind::Webp
            | FileKind::Gif
            | FileKind::Mp3
            | FileKind::Pdf
            | FileKind::Docx
            | FileKind::Xlsx
            | FileKind::Pptx
    )
}

pub fn scan(kind: FileKind, data: &[u8]) -> Option<Result<Vec<MetaField>>> {
    Some(match kind {
        FileKind::Jpeg => jpeg::scan(data),
        FileKind::Png => png::scan(data),
        FileKind::Webp => webp::scan(data),
        FileKind::Gif => gif::scan(data),
        FileKind::Mp3 => mp3::scan(data),
        FileKind::Pdf => pdf::scan(data),
        FileKind::Docx | FileKind::Xlsx | FileKind::Pptx => office::scan(data),
        _ => return None,
    })
}

pub type Stripped = (Vec<u8>, Vec<String>);

pub fn strip(kind: FileKind, data: &[u8], policy: &Policy) -> Option<Result<Stripped>> {
    Some(match kind {
        FileKind::Jpeg => jpeg::strip(data, policy),
        FileKind::Png => png::strip(data, policy),
        FileKind::Webp => webp::strip(data, policy),
        FileKind::Gif => gif::strip(data, policy),
        FileKind::Mp3 => mp3::strip(data, policy),
        FileKind::Pdf => pdf::strip(data, policy),
        FileKind::Docx | FileKind::Xlsx | FileKind::Pptx => office::strip(data, policy),
        _ => return None,
    })
}

/// Format-specific integrity check of a scrubbed output: it must still parse
/// (and for images, decode) after cleaning.
pub fn validate(kind: FileKind, data: &[u8]) -> Result<()> {
    match kind {
        FileKind::Jpeg | FileKind::Png | FileKind::Webp | FileKind::Gif => {
            let fmt = match kind {
                FileKind::Jpeg => image::ImageFormat::Jpeg,
                FileKind::Png => image::ImageFormat::Png,
                FileKind::Gif => image::ImageFormat::Gif,
                _ => image::ImageFormat::WebP,
            };
            image::load_from_memory_with_format(data, fmt)
                .map(|_| ())
                .map_err(|e| anyhow::anyhow!("cleaned image no longer decodes: {e}"))
        }
        FileKind::Pdf => lopdf::Document::load_mem(data)
            .map(|d| {
                if d.get_pages().is_empty() {
                    tracing::warn!("cleaned PDF has no pages");
                }
            })
            .map_err(|e| anyhow::anyhow!("cleaned PDF no longer parses: {e}")),
        FileKind::Docx | FileKind::Xlsx | FileKind::Pptx => office::scan(data).map(|_| ()),
        FileKind::Mp3 => mp3::scan(data).map(|_| ()),
        _ => Ok(()),
    }
}
