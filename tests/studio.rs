//! End-to-end tests for the inspection/cleaning studio commands. Everything
//! runs in temp dirs with private XDG dirs and no external tools on PATH.

use assert_cmd::Command;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

fn cmd(home: &Path) -> Command {
    let mut c = Command::cargo_bin("metaclean").unwrap();
    c.env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("cfg"))
        .env_remove("METACLEAN_CONFIG")
        .env("PATH", "/nonexistent");
    c
}

fn json(c: &mut Command) -> (i32, Value) {
    let o = c.output().unwrap();
    let v = serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "bad JSON ({e}): {}\n{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    });
    (o.status.code().unwrap(), v)
}

fn jpeg_with_comment(dir: &Path, name: &str, shade: u8) -> PathBuf {
    let img = image::RgbImage::from_fn(16, 16, |x, y| {
        image::Rgb([x as u8 * 16, y as u8 * 16, shade])
    });
    let mut buf = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut buf),
        image::ImageFormat::Jpeg,
    )
    .unwrap();
    let mut out = buf[..2].to_vec();
    let c = b"secret comment by alice";
    out.extend_from_slice(&[0xFF, 0xFE, 0, (c.len() + 2) as u8]);
    out.extend_from_slice(c);
    out.extend_from_slice(&buf[2..]);
    let p = dir.join(name);
    fs::write(&p, out).unwrap();
    p
}

fn gif_with_comment(p: &Path) {
    use image::codecs::gif::GifEncoder;
    let mut base = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut base);
        let img = image::RgbaImage::from_pixel(3, 3, image::Rgba([10, 200, 30, 255]));
        enc.encode_frame(image::Frame::new(img)).unwrap();
    }
    // Header + LSD + global colour table, then insert a comment extension.
    let gct = if base[10] & 0x80 != 0 {
        3 * (1usize << ((base[10] & 7) + 1))
    } else {
        0
    };
    let head = 13 + gct;
    let mut out = base[..head].to_vec();
    out.extend_from_slice(&[0x21, 0xFE, 11]);
    out.extend_from_slice(b"from-laptop");
    out.push(0);
    out.extend_from_slice(&base[head..]);
    fs::write(p, out).unwrap();
}

#[test]
fn inspect_batch_json_lists_files_categories_and_plan() {
    let d = tempfile::tempdir().unwrap();
    let w = d.path().join("w");
    fs::create_dir_all(w.join("sub")).unwrap();
    jpeg_with_comment(&w, "a.jpg", 1);
    jpeg_with_comment(&w.join("sub"), "b.jpg", 2);
    fs::write(w.join("notes.bin"), b"\x00\x01").unwrap();
    let (code, v) = json(cmd(d.path()).args(["--json", "inspect", "-r"]).arg(&w));
    assert_eq!(code, 4, "unsupported file present: {v}");
    assert_eq!(v["schema_version"], 2);
    assert_eq!(v["policy"]["name"], "share-online");
    assert_eq!(v["summary"]["files"], 3);
    assert_eq!(v["summary"]["inspected"], 2);
    assert_eq!(v["summary"]["unsupported"], 1);
    let files = v["files"].as_array().unwrap();
    let a = files
        .iter()
        .find(|f| f["path"].as_str().unwrap().ends_with("a.jpg"))
        .unwrap();
    assert_eq!(a["status"], "inspected");
    assert_eq!(a["media"]["width"], 16);
    assert_eq!(a["media"]["mime"], "image/jpeg");
    assert_eq!(a["plan"]["would_remove"], 1);
    assert_eq!(a["categories"][0]["category"], "comment");
    assert_eq!(a["categories"][0]["disposition"], "remove");
    assert_eq!(a["sha256"].as_str().unwrap().len(), 64);
    assert!(a["thumbnails"].as_array().unwrap().is_empty());
    let bin = files.iter().find(|f| f["status"] == "unsupported").unwrap();
    assert!(bin["error"].as_str().unwrap().contains("no inspector"));
}

#[test]
fn verify_emits_privsec_report_v1_and_redacts_values() {
    let d = tempfile::tempdir().unwrap();
    let p = jpeg_with_comment(d.path(), "p.jpg", 3);
    let (code, v) = json(cmd(d.path()).args(["--json", "verify"]).arg(&p));
    assert_eq!(code, 3);
    assert_eq!(v["schema"], "privsec.report/v1");
    assert_eq!(v["tool"], "metaclean");
    assert_eq!(v["state"], "succeeded");
    for k in ["id", "kind", "started_at", "finished_at"] {
        assert!(v["operation"][k].is_string(), "operation.{k}");
    }
    assert!(v["limitations"].as_array().unwrap().len() >= 3);
    let f = &v["findings"][0];
    assert_eq!(f["id"], "metadata.remaining.comment");
    assert_eq!(f["severity"], "attention_recommended");
    assert_eq!(f["status"], "observed");
    assert_eq!(f["confidence"], "high");
    let text = v.to_string();
    assert!(
        !text.contains("alice"),
        "values must be redacted by default"
    );
    assert_eq!(v["files"][0]["status"], "metadata_remaining");

    let (_, shown) = json(
        cmd(d.path())
            .args(["--json", "verify", "--show-values"])
            .arg(&p),
    );
    assert!(shown.to_string().contains("alice"));

    // Clean after scrub; unsupported is "unavailable", never a pass.
    cmd(d.path())
        .args(["scrub", "--in-place"])
        .arg(&p)
        .assert()
        .success();
    let (code, v) = json(cmd(d.path()).args(["--json", "verify"]).arg(&p));
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["findings"][0]["id"], "metadata.none_removable");
    let bin = d.path().join("x.bin");
    fs::write(&bin, b"\x00\x01").unwrap();
    let (code, v) = json(cmd(d.path()).args(["--json", "verify"]).arg(&bin));
    assert_eq!(code, 4);
    assert_eq!(v["state"], "unavailable");
    assert_eq!(v["findings"][0]["status"], "unavailable");
    assert_eq!(v["checks"][0]["state"], "skipped");
}

#[test]
fn output_dir_mirrors_subdirectories_and_refuses_symlinked_dirs() {
    let d = tempfile::tempdir().unwrap();
    let w = d.path().join("w");
    fs::create_dir_all(w.join("sub")).unwrap();
    jpeg_with_comment(&w, "x.jpg", 1);
    jpeg_with_comment(&w.join("sub"), "x.jpg", 2);
    let out = d.path().join("out");
    let (code, v) = json(
        cmd(d.path())
            .args(["--json", "scrub", "-r", "--output-dir"])
            .arg(&out)
            .arg(&w),
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["summary"]["cleaned"], 2);
    assert!(out.join("x.cleaned.jpg").is_file());
    assert!(out.join("sub/x.cleaned.jpg").is_file(), "no name collision");
    assert_eq!(v["output_dir"], out.display().to_string());
    assert!(w.join("x.jpg").exists() && !w.join("x.cleaned.jpg").exists());

    // A symlinked sub-directory inside the output dir is not followed.
    let out2 = d.path().join("out2");
    let elsewhere = d.path().join("elsewhere");
    fs::create_dir_all(&out2).unwrap();
    fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, out2.join("sub")).unwrap();
    let (code, v) = json(
        cmd(d.path())
            .args(["--json", "scrub", "-r", "--output-dir"])
            .arg(&out2)
            .arg(&w),
    );
    assert_eq!(code, 1);
    assert_eq!(v["summary"]["failed"], 1);
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);

    // --output-dir pointing at a file is a usage error; dry-run creates nothing.
    let file = d.path().join("plain");
    fs::write(&file, b"x").unwrap();
    cmd(d.path())
        .args(["scrub", "--output-dir"])
        .arg(&file)
        .arg(w.join("x.jpg"))
        .assert()
        .code(1);
    let out3 = d.path().join("out3");
    cmd(d.path())
        .args(["--dry-run", "scrub", "--output-dir"])
        .arg(&out3)
        .arg(w.join("x.jpg"))
        .assert()
        .success();
    assert!(!out3.exists());
}

#[test]
fn scrub_json_has_before_after_verification_and_progress() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("anim.gif");
    gif_with_comment(&p);
    let o = cmd(d.path())
        .args(["--json", "--progress", "scrub", "-p", "strict"])
        .arg(&p)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let r = &v["results"][0];
    assert_eq!(r["kind"], "gif");
    assert_eq!(r["outcome"], "cleaned");
    assert_eq!(v["policy"]["name"], "strict");
    assert_eq!(r["categories"][0]["category"], "comment");
    assert_eq!(r["categories"][0]["before"], 1);
    assert_eq!(r["categories"][0]["after"], 0);
    assert_eq!(r["verification"]["method"], "builtin_rescan");
    assert_eq!(r["verification"]["integrity"]["check"], "image_decode");
    assert_eq!(r["verification"]["content"]["method"], "decoded_frames");
    assert_eq!(r["verification"]["content"]["result"], "identical");
    let progress: Value =
        serde_json::from_str(String::from_utf8_lossy(&o.stderr).lines().next().unwrap()).unwrap();
    assert_eq!(progress["event"], "progress");
    assert_eq!(progress["status"], "cleaned");
    assert_eq!(progress["total"], 1);
    let cleaned = d.path().join("anim.cleaned.gif");
    assert!(!String::from_utf8_lossy(&fs::read(&cleaned).unwrap()).contains("from-laptop"));

    // diff: before/after with identical content.
    let (code, v) = json(cmd(d.path()).args(["--json", "diff"]).arg(&p).arg(&cleaned));
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["removed"][0]["category"], "comment");
    assert!(v["added"].as_array().unwrap().is_empty());
    assert_eq!(v["content"]["result"], "identical");
    assert_eq!(v["remaining_removable"], 0);
    assert_eq!(v["original"]["media"]["frames"], 1);

    // diff of two different images: content differs -> exit 3.
    let a = jpeg_with_comment(d.path(), "a.jpg", 1);
    let b = jpeg_with_comment(d.path(), "b.jpg", 250);
    let (code, v) = json(cmd(d.path()).args(["--json", "diff"]).arg(&a).arg(&b));
    assert_eq!(code, 3);
    assert_eq!(v["content"]["result"], "differs");
}

#[test]
fn policies_from_config_and_errors_as_json() {
    let d = tempfile::tempdir().unwrap();
    let cfgdir = d.path().join("cfg/metaclean");
    fs::create_dir_all(&cfgdir).unwrap();
    fs::write(
        cfgdir.join("config.toml"),
        "policy = \"photos\"\n[policy.photos]\ndescription = \"phone pictures\"\nkeep_orientation = true\n",
    )
    .unwrap();
    let (code, v) = json(cmd(d.path()).args(["--json", "policies"]));
    assert_eq!(code, 0);
    assert_eq!(v["default"], "photos");
    let names: Vec<&str> = v["policies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["share-online", "keep-color", "strict", "photos"]);
    assert_eq!(v["toggles"].as_array().unwrap().len(), 2);

    let p = jpeg_with_comment(d.path(), "p.jpg", 9);
    let (_, v) = json(cmd(d.path()).args(["--json", "inspect"]).arg(&p));
    assert_eq!(v["policy"]["name"], "photos");
    assert_eq!(v["policy"]["keep_color_profile"], false);

    let (code, v) = json(
        cmd(d.path())
            .args(["--json", "scrub", "-p", "nope"])
            .arg(&p),
    );
    assert_eq!(code, 1);
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("unknown policy"));

    let (code, v) = json(cmd(d.path()).args(["--json", "formats"]));
    assert_eq!(code, 0);
    let gif = v["formats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["kind"] == "gif")
        .unwrap();
    assert_eq!(gif["builtin"], true);
    assert_eq!(v["external"]["exiftool"], false);
}

#[test]
fn backups_list_restore_and_prune_via_cli() {
    let d = tempfile::tempdir().unwrap();
    let p = jpeg_with_comment(d.path(), "p.jpg", 4);
    let original = fs::read(&p).unwrap();
    let (_, s) = json(
        cmd(d.path())
            .args(["--json", "scrub", "--in-place"])
            .arg(&p),
    );
    let id = s["results"][0]["backup_id"].as_str().unwrap().to_string();

    let (code, l) = json(cmd(d.path()).args(["--json", "backups", "list", "--verify"]));
    assert_eq!(code, 0);
    assert_eq!(l["backups"][0]["id"], id);
    assert_eq!(l["backups"][0]["integrity"], "ok");
    assert_eq!(l["backups"][0]["original_state"], "cleaned_output");
    assert_eq!(l["retention"]["keep_count"], 50);

    // The user edits the cleaned file: restore must refuse to clobber it.
    fs::write(&p, b"user's newer work").unwrap();
    let (code, r) = json(cmd(d.path()).args(["--json", "backups", "restore", &id]));
    assert_eq!(code, 3);
    assert_eq!(r["outcome"], "refused");
    assert_eq!(fs::read(&p).unwrap(), b"user's newer work");
    let to = d.path().join("restored.jpg");
    let (code, r) = json(
        cmd(d.path())
            .args(["--json", "backups", "restore", &id, "--to"])
            .arg(&to),
    );
    assert_eq!(code, 0, "{r}");
    assert_eq!(r["outcome"], "restored");
    assert_eq!(r["verified"], true);
    assert_eq!(fs::read(&to).unwrap(), original);

    // Prune: plan only without --yes (exit 3), then delete.
    let (code, pr) = json(cmd(d.path()).args(["--json", "backups", "prune", "--keep", "0"]));
    assert_eq!(code, 3);
    assert_eq!(pr["status"], "planned");
    assert_eq!(pr["candidates"].as_array().unwrap().len(), 1);
    let (code, pr) =
        json(cmd(d.path()).args(["--json", "backups", "prune", "--keep", "0", "--yes"]));
    assert_eq!(code, 0);
    assert_eq!(pr["deleted"][0], id);
    let (_, l) = json(cmd(d.path()).args(["--json", "backups", "list"]));
    assert!(l["backups"].as_array().unwrap().is_empty());
}

#[test]
fn preview_script_is_read_only() {
    let Some(bash) = std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join("bash"))
            .find(|b| b.is_file())
    }) else {
        eprintln!("bash not found; skipping");
        return;
    };
    let d = tempfile::tempdir().unwrap();
    let p = jpeg_with_comment(d.path(), "photo.jpg", 5);
    let before = fs::read(&p).unwrap();
    // Fake terminal emulator that just runs the command it is given.
    let bin = d.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let term = bin.join("xterm");
    fs::write(&term, format!("#!{}\nshift\nexec \"$@\"\n", bash.display())).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&term, fs::Permissions::from_mode(0o755)).unwrap();
    fs::copy(&bash, bin.join("bash")).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("contrib/metaclean-preview");
    let o = std::process::Command::new(&bash)
        .arg(&script)
        .arg(&p)
        .env("PATH", &bin)
        .env("METACLEAN", assert_cmd::cargo::cargo_bin("metaclean"))
        .env("XDG_DATA_HOME", d.path().join("data"))
        .env("XDG_CONFIG_HOME", d.path().join("cfg"))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(text.contains("[comment] Comment"), "{text}");
    assert!(text.contains("nothing was changed"));
    assert_eq!(fs::read(&p).unwrap(), before);
    assert!(!d.path().join("photo.cleaned.jpg").exists());
    assert!(!d.path().join("data").exists(), "no backups created");
}
