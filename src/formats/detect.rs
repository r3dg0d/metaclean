use super::FileKind;
use std::path::Path;

/// Detect from content first (extension is only a fallback, so a renamed
/// file is still handled by the right cleaner).
pub fn detect_kind_bytes(data: &[u8], path: &Path) -> FileKind {
    if let Some(kind) = infer::get(data) {
        if let Some(k) = from_mime(kind.mime_type()) {
            return k;
        }
    }
    from_extension(path)
}

fn from_mime(m: &str) -> Option<FileKind> {
    Some(match m {
        "image/jpeg" => FileKind::Jpeg,
        "image/png" => FileKind::Png,
        "image/webp" => FileKind::Webp,
        "image/gif" => FileKind::Gif,
        "image/heic" | "image/heif" => FileKind::Heic,
        "video/mp4" => FileKind::Mp4,
        "video/quicktime" => FileKind::Mov,
        "audio/mpeg" => FileKind::Mp3,
        "audio/x-flac" | "audio/flac" => FileKind::Flac,
        "audio/x-wav" | "audio/wav" => FileKind::Wav,
        "application/pdf" => FileKind::Pdf,
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => FileKind::Docx,
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => FileKind::Xlsx,
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
            FileKind::Pptx
        }
        _ => return None,
    })
}

fn from_extension(path: &Path) -> FileKind {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => FileKind::Jpeg,
        "png" => FileKind::Png,
        "webp" => FileKind::Webp,
        "gif" => FileKind::Gif,
        "heic" | "heif" => FileKind::Heic,
        "mp4" | "m4v" => FileKind::Mp4,
        "mov" => FileKind::Mov,
        "mp3" => FileKind::Mp3,
        "flac" => FileKind::Flac,
        "wav" => FileKind::Wav,
        "pdf" => FileKind::Pdf,
        "docx" => FileKind::Docx,
        "xlsx" => FileKind::Xlsx,
        "pptx" => FileKind::Pptx,
        _ => FileKind::Unknown,
    }
}

impl FileKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FileKind::Jpeg => "jpeg",
            FileKind::Png => "png",
            FileKind::Webp => "webp",
            FileKind::Gif => "gif",
            FileKind::Heic => "heic",
            FileKind::Mp4 => "mp4",
            FileKind::Mov => "mov",
            FileKind::Mp3 => "mp3",
            FileKind::Flac => "flac",
            FileKind::Wav => "wav",
            FileKind::Pdf => "pdf",
            FileKind::Docx => "docx",
            FileKind::Xlsx => "xlsx",
            FileKind::Pptx => "pptx",
            FileKind::Unknown => "unknown",
        }
    }
}
