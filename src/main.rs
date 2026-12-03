mod commands;
mod formats;
mod policy;
mod report;
mod scrub;
mod util;

use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand};
use clap_complete::{generate, Shell};
use std::io;
use std::path::PathBuf;
use util::config::AppConfig;
use util::output::OutputOpts;
use util::walk;
use util::xdg::XdgPaths;

#[derive(Parser, Debug)]
#[command(
    name = "metaclean",
    author = "r3dg0d",
    version,
    about = "Metadata inspector and scrubber for images, audio, video, PDF, and Office documents",
    long_about = "Inspect and scrub privacy-sensitive metadata (EXIF GPS, timestamps, authors, \
ID3, PDF Info, OOXML core props, embedded thumbnails, …).\n\n\
Originals are preserved by default: a cleaned copy is written beside the file. \
--in-place replaces atomically and keeps a backup under $XDG_DATA_HOME/metaclean/backups/ \
(see `metaclean backups`).\n\n\
Exit codes: 0 all cleaned/unchanged/clean, 1 error or a file failed, 3 metadata remains \
(partially cleaned / verify found some) or an action was refused / needs --yes, \
4 unsupported file(s), 130 cancelled."
)]
struct Cli {
    /// Machine-readable output on stdout (human text and logs go to stderr)
    #[arg(long, global = true)]
    json: bool,
    #[arg(long, short = 'v', global = true)]
    verbose: bool,
    #[arg(long, short = 'q', global = true)]
    quiet: bool,
    #[arg(long, global = true, env = "METACLEAN_CONFIG")]
    config: Option<PathBuf>,
    /// Describe what would change; write nothing
    #[arg(long, global = true)]
    dry_run: bool,
    /// Emit one JSON progress line per file on stderr
    #[arg(long, global = true)]
    progress: bool,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Args, Debug)]
struct PolicyArgs {
    /// Removal policy (see `metaclean policies`); default from config
    #[arg(long, short = 'p')]
    policy: Option<String>,
    /// Also remove embedded colour profiles (may change how colours render)
    #[arg(long)]
    strip_color_profile: bool,
    /// Also remove JPEG orientation (image may display rotated)
    #[arg(long)]
    strip_orientation: bool,
}

#[derive(Args, Debug)]
struct Targets {
    /// Files, or directories with --recursive
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Recurse into directories (symlinks are not followed)
    #[arg(long, short = 'r')]
    recursive: bool,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Inspect metadata and embedded thumbnails (read-only)
    Inspect {
        #[command(flatten)]
        targets: Targets,
        #[command(flatten)]
        policy: PolicyArgs,
    },
    /// Remove metadata. Writes `<name>.cleaned.<ext>` beside each file by default
    Scrub {
        #[command(flatten)]
        targets: Targets,
        #[command(flatten)]
        policy: PolicyArgs,
        /// Replace originals atomically (a backup is kept unless --no-backup)
        #[arg(long, conflicts_with = "output")]
        in_place: bool,
        /// Explicit output path (single file only)
        #[arg(long, short = 'o')]
        output: Option<PathBuf>,
        /// Write outputs into this directory (sub-directories mirrored with --recursive)
        #[arg(long, conflicts_with_all = ["output", "in_place"])]
        output_dir: Option<PathBuf>,
        /// Replace an existing output file
        #[arg(long)]
        overwrite: bool,
        /// With --in-place: do not keep a backup of the original
        #[arg(long, requires = "in_place")]
        no_backup: bool,
    },
    /// Check files for remaining removable metadata (exit 3 if any);
    /// --json emits privsec.report/v1
    Verify {
        #[command(flatten)]
        targets: Targets,
        #[command(flatten)]
        policy: PolicyArgs,
        /// Include metadata values in findings (omitted by default)
        #[arg(long)]
        show_values: bool,
    },
    /// Compare an original with its cleaned copy (metadata and content)
    Diff {
        original: PathBuf,
        cleaned: PathBuf,
        #[command(flatten)]
        policy: PolicyArgs,
    },
    /// List removal policies (built-in and from config)
    Policies,
    /// List supported formats and what is removed/kept
    Formats,
    /// Manage backups made by `scrub --in-place`
    Backups {
        #[command(subcommand)]
        action: BackupAction,
    },
    /// Generate shell completions
    Completions {
        #[arg(value_enum)]
        shell: Shell,
    },
}

#[derive(Subcommand, Debug)]
enum BackupAction {
    /// List backups (newest first)
    List {
        /// Hash backups and originals to report integrity and restore state
        #[arg(long)]
        verify: bool,
    },
    /// Restore a backup atomically; never overwrites anything except the
    /// exact cleaned output metaclean wrote
    Restore {
        /// Backup id from `backups list`
        id: String,
        /// Restore to this new path instead of the original location
        #[arg(long)]
        to: Option<PathBuf>,
    },
    /// Delete backups beyond the retention limits (needs --yes)
    Prune {
        /// Keep at most this many backups (default: config backup_keep_count)
        #[arg(long)]
        keep: Option<usize>,
        /// Delete backups older than this (default: config backup_max_age_days)
        #[arg(long)]
        older_than_days: Option<u64>,
        /// Actually delete (permanently); without it the plan is shown
        #[arg(long)]
        yes: bool,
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
    let json = std::env::args().any(|a| a == "--json");
    match real_main() {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            if json {
                // A complete error document, never partial JSON.
                println!(
                    "{}",
                    serde_json::json!({
                        "schema_version": 1,
                        "error": { "code": "error", "message": format!("{e:#}") }
                    })
                );
            }
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
    }
}

fn select(cfg: &AppConfig, p: &PolicyArgs) -> Result<policy::Selected> {
    policy::select(
        cfg,
        p.policy.as_deref(),
        p.strip_color_profile,
        p.strip_orientation,
    )
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    init_tracing(cli.verbose, cli.quiet);
    let out = OutputOpts {
        json: cli.json,
        quiet: cli.quiet,
        verbose: cli.verbose,
        progress: cli.progress,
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
    let collect = |t: &Targets| walk::collect(&t.files, t.recursive, &cfg.default_suffix);

    match cli.command {
        Commands::Inspect { targets, policy } => {
            commands::inspect::run(&out, &cfg, &select(&cfg, &policy)?, &collect(&targets)?)
        }
        Commands::Scrub {
            targets,
            policy,
            in_place,
            output,
            output_dir,
            overwrite,
            no_backup,
        } => {
            let sel = select(&cfg, &policy)?;
            let files = collect(&targets)?;
            commands::scrub::run(
                &out,
                &cfg,
                &paths,
                &commands::scrub::ScrubRequest {
                    targets: &files,
                    policy: &sel,
                    in_place,
                    output: output.as_deref(),
                    output_dir: output_dir.as_deref(),
                    overwrite,
                    backup: !no_backup,
                    dry_run: cli.dry_run,
                },
            )
        }
        Commands::Verify {
            targets,
            policy,
            show_values,
        } => commands::verify::run(
            &out,
            &cfg,
            &select(&cfg, &policy)?,
            &collect(&targets)?,
            show_values,
        ),
        Commands::Diff {
            original,
            cleaned,
            policy,
        } => commands::diff::run(&out, &cfg, &select(&cfg, &policy)?, &original, &cleaned),
        Commands::Policies => commands::info::policies(&out, &cfg),
        Commands::Formats => commands::info::formats(&out, &cfg),
        Commands::Backups { action } => match action {
            BackupAction::List { verify } => commands::backups::list(&out, &cfg, &paths, verify),
            BackupAction::Restore { id, to } => {
                commands::backups::restore(&out, &cfg, &paths, &id, to.as_deref(), cli.dry_run)
            }
            BackupAction::Prune {
                keep,
                older_than_days,
                yes,
            } => commands::backups::prune(
                &out,
                &cfg,
                &paths,
                keep,
                older_than_days,
                yes,
                cli.dry_run,
            ),
        },
        Commands::Completions { .. } => unreachable!(),
    }
}
