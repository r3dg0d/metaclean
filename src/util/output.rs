use serde::Serialize;
use std::io::{self, Write};

#[derive(Clone, Copy, Debug)]
pub struct OutputOpts {
    pub json: bool,
    pub quiet: bool,
    pub verbose: bool,
    pub progress: bool,
}

#[allow(dead_code)]
impl OutputOpts {
    pub fn print_human(&self, msg: &str) {
        if !self.json && !self.quiet {
            println!("{msg}");
        }
    }

    pub fn print_verbose(&self, msg: &str) {
        if self.verbose && !self.quiet {
            eprintln!("[verbose] {msg}");
        }
    }

    pub fn emit_or_human<T: Serialize>(
        &self,
        value: &T,
        human: impl FnOnce() -> String,
    ) -> anyhow::Result<()> {
        // Render fully first so a failure never leaves partial JSON.
        let text = if self.json {
            serde_json::to_string_pretty(value)?
        } else if !self.quiet {
            human()
        } else {
            return Ok(());
        };
        let mut o = io::stdout().lock();
        match writeln!(o, "{text}").and_then(|_| o.flush()) {
            // A closed pipe (`| head`) is not an error worth reporting.
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            r => Ok(r?),
        }
    }

    pub fn warn(&self, msg: &str) {
        if !self.quiet {
            let _ = writeln!(io::stderr(), "warning: {msg}");
        }
    }
}

impl OutputOpts {
    /// One JSON line on stderr per processed file (`--progress`), so a UI can
    /// show progress while the complete document is still being built.
    pub fn progress(&self, command: &str, index: usize, total: usize, path: &str, status: &str) {
        if self.progress {
            let line = serde_json::json!({
                "schema_version": 1,
                "event": "progress",
                "command": command,
                "index": index,
                "total": total,
                "path": path,
                "status": status,
            });
            let _ = writeln!(io::stderr(), "{line}");
        }
    }
}
