use assert_cmd::Command;
use predicates::prelude::*;
use std::io::Write;
use tempfile::TempDir;

#[test]
fn help_works() {
    Command::cargo_bin("metaclean")
        .unwrap()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("Inspect and scrub"));
}

#[test]
fn version_works() {
    Command::cargo_bin("metaclean")
        .unwrap()
        .arg("--version")
        .assert()
        .success();
}

#[test]
fn completions() {
    Command::cargo_bin("metaclean")
        .unwrap()
        .args(["completions", "bash"])
        .assert()
        .success();
}

#[test]
fn inspect_and_scrub_jpeg_dry_run() {
    let dir = TempDir::new().unwrap();
    // Minimal JPEG (1x1) bytes
    let jpeg_path = dir.path().join("test.jpg");
    // Tiny valid JPEG
    let bytes: &[u8] = &[
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06, 0x07, 0x06,
        0x05, 0x08, 0x07, 0x07, 0x07, 0x09, 0x09, 0x08, 0x0A, 0x0C, 0x14, 0x0D, 0x0C, 0x0B, 0x0B,
        0x0C, 0x19, 0x12, 0x13, 0x0F, 0x14, 0x1D, 0x1A, 0x1F, 0x1E, 0x1D, 0x1A, 0x1C, 0x1C, 0x20,
        0x24, 0x2E, 0x27, 0x20, 0x22, 0x2C, 0x23, 0x1C, 0x1C, 0x28, 0x37, 0x29, 0x2C, 0x30, 0x31,
        0x34, 0x34, 0x34, 0x1F, 0x27, 0x39, 0x3D, 0x38, 0x32, 0x3C, 0x2E, 0x33, 0x34, 0x32, 0xFF,
        0xC0, 0x00, 0x0B, 0x08, 0x00, 0x01, 0x00, 0x01, 0x01, 0x01, 0x11, 0x00, 0xFF, 0xC4, 0x00,
        0x1F, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B,
        0xFF, 0xC4, 0x00, 0xB5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05, 0x05,
        0x04, 0x04, 0x00, 0x00, 0x01, 0x7D, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
        0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xA1, 0x08,
        0x23, 0x42, 0xB1, 0xC1, 0x15, 0x52, 0xD1, 0xF0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0A,
        0x16, 0x17, 0x18, 0x19, 0x1A, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x34, 0x35, 0x36, 0x37,
        0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x53, 0x54, 0x55, 0x56,
        0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6A, 0x73, 0x74, 0x75,
        0x76, 0x77, 0x78, 0x79, 0x7A, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x92, 0x93,
        0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9,
        0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6,
        0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE1, 0xE2,
        0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7,
        0xF8, 0xF9, 0xFA, 0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0x7B, 0xDF,
        0xFF, 0xD9,
    ];
    let mut f = std::fs::File::create(&jpeg_path).unwrap();
    f.write_all(bytes).unwrap();

    Command::cargo_bin("metaclean")
        .unwrap()
        .args(["inspect", jpeg_path.to_str().unwrap()])
        .assert()
        .success();

    Command::cargo_bin("metaclean")
        .unwrap()
        .args(["--dry-run", "scrub", jpeg_path.to_str().unwrap()])
        .assert()
        .success()
        .stdout(predicate::str::contains("dry-run").or(predicate::str::contains("source")));
}

fn jpeg_with_comment(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let img = image::RgbImage::from_fn(16, 16, |x, y| image::Rgb([x as u8 * 16, y as u8 * 16, 40]));
    let mut buf = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut buf),
        image::ImageFormat::Jpeg,
    )
    .unwrap();
    let mut out = buf[..2].to_vec();
    let c = b"secret comment";
    out.extend_from_slice(&[0xFF, 0xFE, 0, (c.len() + 2) as u8]);
    out.extend_from_slice(c);
    out.extend_from_slice(&buf[2..]);
    let p = dir.join(name);
    std::fs::write(&p, out).unwrap();
    p
}

fn cmd(home: &std::path::Path) -> Command {
    let mut c = Command::cargo_bin("metaclean").unwrap();
    c.env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("cfg"))
        .env("PATH", "/nonexistent"); // no exiftool/mat2: built-in only
    c
}

#[test]
fn batch_reports_outcomes_and_exit_code_for_unsupported() {
    let d = tempfile::tempdir().unwrap();
    let work = d.path().join("w");
    std::fs::create_dir(&work).unwrap();
    jpeg_with_comment(&work, "a.jpg");
    std::fs::write(work.join("b.txt"), "plain").unwrap();
    let out = cmd(d.path())
        .args(["--json", "scrub", "-r"])
        .arg(&work)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["summary"]["cleaned"], 1);
    assert_eq!(v["summary"]["unsupported"], 1);
    assert!(work.join("a.cleaned.jpg").exists());
    assert!(
        !work.join("b.cleaned.txt").exists(),
        "unsupported files must not be copied"
    );
    // Re-run: outputs exist, so the cleaned file now fails instead of clobbering.
    let again = cmd(d.path())
        .args(["scrub", "-r"])
        .arg(&work)
        .output()
        .unwrap();
    assert_eq!(again.status.code(), Some(1));
}

#[test]
fn verify_exit_codes_and_in_place_backup() {
    let d = tempfile::tempdir().unwrap();
    let p = jpeg_with_comment(d.path(), "p.jpg");
    cmd(d.path()).arg("verify").arg(&p).assert().code(3);
    cmd(d.path())
        .args(["scrub", "--in-place"])
        .arg(&p)
        .assert()
        .success();
    cmd(d.path()).arg("verify").arg(&p).assert().success();
    let backups: Vec<_> = std::fs::read_dir(d.path().join("data/metaclean/backups"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(backups.iter().filter(|n| n.ends_with(".bak")).count(), 1);
    assert_eq!(
        backups.iter().filter(|n| n.ends_with(".bak.json")).count(),
        1
    );
}

#[test]
fn output_requires_single_file_and_rejects_bad_suffix_config() {
    let d = tempfile::tempdir().unwrap();
    let a = jpeg_with_comment(d.path(), "a.jpg");
    let b = jpeg_with_comment(d.path(), "b.jpg");
    cmd(d.path())
        .args(["scrub", "-o", "x.jpg"])
        .args([&a, &b])
        .assert()
        .failure();
    std::fs::create_dir_all(d.path().join("cfg/metaclean")).unwrap();
    std::fs::write(
        d.path().join("cfg/metaclean/config.toml"),
        "default_suffix = \"/../../x\"\n",
    )
    .unwrap();
    cmd(d.path()).arg("scrub").arg(&a).assert().failure();
}
