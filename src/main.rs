mod commands;
mod formats;
mod policy;
mod scrub;
mod util;

use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::{generate, Shell};
use std::io;
use std::path::PathBuf;
use util::config::AppConfig;
use util::output::OutputOpts;
use util::xdg::XdgPaths;

#[derive(Parser, Debug)]
#[command(
    name = "metaclean",
    author = "r3dg0d",
    version,
    about = "Metadata inspector and scrubber for images, audio, video, PDF, and Office documents",
    long_about = "Inspect and scrub privacy-sensitive metadata (EXIF GPS, timestamps, authors, \
ID3, PDF Info, OOXML core props, …).\n\n\
Originals are preserved by default: a cleaned copy is written beside the file. \
--in-place replaces atomically and keeps a backup under $XDG_DATA_HOME/metaclean/backups/.\n\n\
Exit codes: 0 all cleaned/unchanged, 1 error or a file failed, 3 metadata remains \
(partially cleaned / verify found some), 4 unsupported file(s), 130 cancelled."
)]
struct Cli {
    #[arg(long, global = true)]
    json: bool,
    #[arg(long, short = 'v', global = true)]
    verbose: bool,
    #[arg(long, short = 'q', global = true)]
    quiet: bool,
    #[arg(long, global = true, env = "METACLEAN_CONFIG")]
    config: Option<PathBuf>,
    #[arg(long, global = true)]
    dry_run: bool,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Inspect metadata in a file (read-only)
    Inspect { file: PathBuf },
    /// Remove metadata. Writes `<name>.cleaned.<ext>` beside each file by default
    Scrub {
        /// Files, or a directory with --recursive
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Recurse into directories (symlinks are not followed)
        #[arg(long, short = 'r')]
        recursive: bool,
        /// Replace originals atomically (a backup is kept unless --no-backup)
        #[arg(long, conflicts_with = "output")]
        in_place: bool,
        /// Explicit output path (single file only)
        #[arg(long, short = 'o')]
        output: Option<PathBuf>,
        /// Write outputs into this directory instead of beside the source
        #[arg(long, conflicts_with_all = ["output", "in_place"])]
        output_dir: Option<PathBuf>,
        /// Replace an existing output file
        #[arg(long)]
        overwrite: bool,
        /// With --in-place: do not keep a backup of the original
        #[arg(long, requires = "in_place")]
        no_backup: bool,
        /// Also remove embedded colour profiles (may change how colours render)
        #[arg(long)]
        strip_color_profile: bool,
        /// Also remove JPEG orientation (image may display rotated)
        #[arg(long)]
        strip_orientation: bool,
    },
    /// Check a file for remaining removable metadata (exit 3 if any)
    Verify { file: PathBuf },
    /// Generate shell completions
    Completions {
        #[arg(value_enum)]
        shell: Shell,
    },
}

fn init_tracing(verbose: bool, quiet: bool) {
    let level = if quiet {
        "error"
    } else if verbose {
        "debug"
    } else {
        "info"
    };
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                tracing_subscriber::EnvFilter::new(format!("{level},lopdf=error"))
            }),
        )
        .with_writer(std::io::stderr)
        .try_init();
}

fn main() {
    match real_main() {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
    }
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    init_tracing(cli.verbose, cli.quiet);
    let out = OutputOpts {
        json: cli.json,
        quiet: cli.quiet,
        verbose: cli.verbose,
    };

    if let Commands::Completions { shell } = &cli.command {
        let mut cmd = Cli::command();
        generate(*shell, &mut cmd, "metaclean", &mut io::stdout());
        return Ok(0);
    }

    let paths = XdgPaths::new()?;
    let cfg_path = cli
        .config
        .clone()
        .unwrap_or_else(|| paths.default_config_file());
    let cfg = AppConfig::load(Some(&cfg_path))?;

    match cli.command {
        Commands::Inspect { file } => commands::inspect::run(&out, &cfg, &file),
        Commands::Scrub {
            files,
            recursive,
            in_place,
            output,
            output_dir,
            overwrite,
            no_backup,
            strip_color_profile,
            strip_orientation,
        } => commands::scrub::run(
            &out,
            &cfg,
            &paths,
            &commands::scrub::ScrubRequest {
                targets: &files,
                recursive,
                in_place,
                output: output.as_deref(),
                output_dir: output_dir.as_deref(),
                overwrite,
                backup: !no_backup,
                strip_color_profile,
                strip_orientation,
                dry_run: cli.dry_run,
            },
        ),
        Commands::Verify { file } => commands::verify::run(&out, &cfg, &file),
        Commands::Completions { .. } => unreachable!(),
    }
}
