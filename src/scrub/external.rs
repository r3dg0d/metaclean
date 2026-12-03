//! Optional external cleaners (mat2, exiftool) for formats metaclean has no
//! built-in lossless cleaner for. They only ever see a private copy of the
//! data inside a fresh temporary directory, run with a timeout, and their
//! result is re-inspected with exiftool when available.

use crate::formats::{categorize, MetaField};
use anyhow::{bail, Context, Result};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(120);

pub fn which(bin: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths).find_map(|dir| {
            let full = dir.join(bin);
            full.is_file().then_some(full)
        })
    })
}

pub fn exiftool_available() -> bool {
    which("exiftool").is_some()
}

pub fn mat2_available() -> bool {
    which("mat2").is_some()
}

pub fn available() -> bool {
    mat2_available() || exiftool_available()
}

pub fn tool_name() -> &'static str {
    if mat2_available() {
        "mat2"
    } else {
        "exiftool"
    }
}

struct Out {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn drain(mut r: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut v = Vec::new();
        let _ = r.by_ref().take(16 << 20).read_to_end(&mut v);
        let _ = std::io::copy(&mut r, &mut std::io::sink());
        v
    })
}

fn reap(c: &mut Child) {
    let _ = c.kill();
    let _ = c.wait();
}

fn run(bin: &Path, args: &[&std::ffi::OsStr], cwd: &Path) -> Result<Out> {
    let mut c = Command::new(bin)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("run {}", bin.display()))?;
    let o = drain(c.stdout.take().expect("stdout"));
    let e = drain(c.stderr.take().expect("stderr"));
    let end = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(s) = c.try_wait()? {
            break s;
        }
        if Instant::now() >= end {
            reap(&mut c);
            bail!("{} timed out after {}s", bin.display(), TIMEOUT.as_secs());
        }
        thread::sleep(Duration::from_millis(25));
    };
    Ok(Out {
        status,
        stdout: o.join().unwrap_or_default(),
        stderr: e.join().unwrap_or_default(),
    })
}

/// Private working copy named like the original (tools dispatch on extension).
fn work_copy(data: &[u8], original: &Path, near: &Path) -> Result<(tempfile::TempDir, PathBuf)> {
    let dir = tempfile::Builder::new()
        .prefix(".metaclean-work-")
        .tempdir_in(near)
        .or_else(|_| tempfile::tempdir())?;
    let ext = original
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("bin");
    let p = dir.path().join(format!("input.{ext}"));
    fs::write(&p, data)?;
    Ok((dir, p))
}

/// Clean bytes with mat2 (preferred) or exiftool. Returns cleaned bytes.
pub fn clean_bytes(
    data: &[u8],
    original: &Path,
    near: &Path,
) -> Result<(Vec<u8>, String, Vec<String>)> {
    let (dir, input) = work_copy(data, original, near)?;
    if let Some(mat2) = which("mat2") {
        let o = run(
            &mat2,
            &["--inplace".as_ref(), input.as_os_str()],
            dir.path(),
        )?;
        if !o.status.success() {
            bail!("mat2 failed: {}", String::from_utf8_lossy(&o.stderr).trim());
        }
        return Ok((
            fs::read(&input)?,
            "mat2".into(),
            vec!["cleaned with mat2".into()],
        ));
    }
    let exif = which("exiftool").context("no external cleaner available")?;
    let o = run(
        &exif,
        &[
            "-all=".as_ref(),
            "-overwrite_original".as_ref(),
            "--".as_ref(),
            input.as_os_str(),
        ],
        dir.path(),
    )?;
    if !o.status.success() {
        bail!(
            "exiftool failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        );
    }
    Ok((
        fs::read(&input)?,
        "exiftool".into(),
        vec!["cleaned with exiftool -all=".into()],
    ))
}

/// Groups exiftool reports that describe the file system or exiftool itself,
/// not metadata stored in the file.
fn not_in_file(group_key: &str) -> bool {
    ["SourceFile", "ExifTool:", "File:", "System:", "Composite:"]
        .iter()
        .any(|p| group_key.starts_with(p))
}

pub fn inspect_bytes(data: &[u8], original: &Path, near: &Path) -> Result<Vec<MetaField>> {
    let exif = which("exiftool").context("exiftool not installed; cannot verify")?;
    let (dir, input) = work_copy(data, original, near)?;
    let o = run(
        &exif,
        &[
            "-json".as_ref(),
            "-a".as_ref(),
            "-G".as_ref(),
            "-s".as_ref(),
            "--".as_ref(),
            input.as_os_str(),
        ],
        dir.path(),
    )?;
    if !o.status.success() {
        bail!(
            "exiftool failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        );
    }
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).context("exiftool JSON")?;
    let mut out = Vec::new();
    if let Some(obj) = v
        .as_array()
        .and_then(|a| a.first())
        .and_then(|x| x.as_object())
    {
        for (k, val) in obj {
            if not_in_file(k) {
                continue;
            }
            out.push(MetaField {
                key: k.clone(),
                value: match val {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                },
                category: categorize(k),
            });
        }
    }
    Ok(out)
}
