//! `policies` and `formats`: static capability listings for UIs.

use crate::formats::{builtin_supported, content, thumbs, FileKind};
use crate::policy::{self, PolicyDef, Toggle, TOGGLES};
use crate::scrub::engine::integrity_check_name;
use crate::scrub::external;
use crate::util::config::AppConfig;
use crate::util::output::OutputOpts;
use anyhow::Result;
use serde::Serialize;

#[derive(Serialize)]
struct Policies<'a> {
    schema_version: u32,
    default: &'a str,
    toggles: &'static [Toggle],
    policies: Vec<PolicyDef>,
    /// Legacy top-level config keys set to false make every policy stricter.
    legacy_overrides: Vec<&'static str>,
}

pub fn policies(out: &OutputOpts, cfg: &AppConfig) -> Result<i32> {
    let mut legacy = vec![];
    if !cfg.keep_color_profile {
        legacy.push("keep_color_profile = false");
    }
    if !cfg.keep_orientation {
        legacy.push("keep_orientation = false");
    }
    let p = Policies {
        schema_version: 1,
        default: &cfg.policy,
        toggles: TOGGLES,
        policies: policy::all(cfg),
        legacy_overrides: legacy,
    };
    out.emit_or_human(&p, || {
        let mut s = String::new();
        for d in &p.policies {
            s.push_str(&format!(
                "{}{} [{}]\n    {}\n    keep_color_profile={} keep_orientation={}\n",
                d.name,
                if d.name == p.default {
                    " (default)"
                } else {
                    ""
                },
                d.source,
                d.description,
                d.keep_color_profile,
                d.keep_orientation
            ));
        }
        for l in &p.legacy_overrides {
            s.push_str(&format!("note: config {l} applies to every policy\n"));
        }
        s.push_str("Document content is never removed by any policy.");
        s
    })?;
    Ok(0)
}

#[derive(Serialize)]
struct Format {
    kind: &'static str,
    mime: Option<&'static str>,
    /// Built-in lossless cleaner with re-scan verification.
    builtin: bool,
    removes: &'static str,
    keeps: &'static str,
    /// Policy toggles that apply to this format.
    keepable: Vec<&'static str>,
    integrity_check: &'static str,
    content_check: &'static str,
    thumbnail_inspection: bool,
}

#[derive(Serialize)]
struct Formats {
    schema_version: u32,
    formats: Vec<Format>,
    external: External,
}

#[derive(Serialize)]
struct External {
    allowed_by_config: bool,
    exiftool: bool,
    mat2: bool,
}

const TABLE: &[(FileKind, &str, &str)] = &[
    (FileKind::Jpeg, "EXIF, XMP, IPTC/Photoshop, MPF and other APPn, comments, JFIF/JFXX/EXIF thumbnails, trailing data", "pixels (byte-identical scan data), ICC profile and orientation per policy"),
    (FileKind::Png, "tEXt/zTXt/iTXt, eXIf, tIME, unknown ancillary chunks, trailing data", "image chunks, transparency/physical size/animation, colour chunks per policy"),
    (FileKind::Webp, "EXIF, XMP, unknown chunks, trailing data", "image/animation chunks, ICCP per policy"),
    (FileKind::Gif, "comments, XMP, 8BIM/IPTC and unknown application extensions, trailing data", "frames, timing, plain-text extensions, loop extension, ICC per policy"),
    (FileKind::Mp3, "ID3v2 (incl. attached pictures), APEv2, ID3v1, TAG+", "audio frames (incl. Xing/LAME header)"),
    (FileKind::Pdf, "Info dictionary, XMP streams, PieceInfo/LastModified, page thumbnails, trailer ID, orphaned objects, incremental updates", "all page content, annotations, form values, attachments, JavaScript"),
    (FileKind::Docx, "core/extended/custom properties, thumbnail, ZIP timestamps/extra fields/comment", "all document content incl. comments and tracked-change authors"),
    (FileKind::Xlsx, "core/extended/custom properties, thumbnail, ZIP timestamps/extra fields/comment", "all document content incl. comments"),
    (FileKind::Pptx, "core/extended/custom properties, thumbnail, ZIP timestamps/extra fields/comment", "all document content incl. comments"),
    (FileKind::Heic, "only via mat2/exiftool when installed", "-"),
    (FileKind::Mp4, "only via mat2/exiftool when installed", "-"),
    (FileKind::Mov, "only via mat2/exiftool when installed", "-"),
    (FileKind::Flac, "only via mat2/exiftool when installed", "-"),
    (FileKind::Wav, "only via mat2/exiftool when installed", "-"),
];

pub fn formats(out: &OutputOpts, cfg: &AppConfig) -> Result<i32> {
    let f = Formats {
        schema_version: 1,
        formats: TABLE
            .iter()
            .map(|(k, removes, keeps)| {
                let b = builtin_supported(*k);
                Format {
                    kind: k.as_str(),
                    mime: content::mime(*k),
                    builtin: b,
                    removes,
                    keeps,
                    keepable: TOGGLES
                        .iter()
                        .filter(|t| t.formats.contains(&k.as_str()))
                        .map(|t| t.key)
                        .collect(),
                    integrity_check: if b { integrity_check_name(*k) } else { "none" },
                    content_check: if b {
                        content::compare(*k, &[], &[]).method
                    } else {
                        "none"
                    },
                    thumbnail_inspection: thumbs::supported(*k),
                }
            })
            .collect(),
        external: External {
            allowed_by_config: cfg.allow_external(),
            exiftool: external::exiftool_available(),
            mat2: external::mat2_available(),
        },
    };
    out.emit_or_human(&f, || {
        let mut s = String::new();
        for x in &f.formats {
            s.push_str(&format!(
                "{:<5} {}\n      removes: {}\n      keeps:   {}\n",
                x.kind,
                if x.builtin { "built-in, verified" } else { "external only" },
                x.removes,
                x.keeps
            ));
        }
        s.push_str(&format!(
            "external tools: exiftool {}, mat2 {} (allowed by config: {})\nTIFF/RAW, SVG, ODF, video and other formats have no built-in cleaner.",
            if f.external.exiftool { "found" } else { "not found" },
            if f.external.mat2 { "found" } else { "not found" },
            f.external.allowed_by_config
        ));
        s
    })?;
    Ok(0)
}
