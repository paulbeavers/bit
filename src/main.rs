//! `bit`: interactive commands for Time Machine–style snapshot backups.

use bit::{backup, config, ops, prune, schedule};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "bit", version, about = "Time Machine-style snapshot backups")]
struct Cli {
    /// Config file for `run`, `status` and `config` (default: ~/.config/bit/config.toml)
    #[arg(short, long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create a new timestamped snapshot of SOURCE inside DEST
    Backup {
        /// Folder to back up
        source: PathBuf,
        /// Backup destination folder (created if missing); snapshots are made inside it
        dest: PathBuf,
        /// Skip files matching PATTERN (* and ? wildcards; trailing / = directories
        /// only; a pattern containing / matches the path relative to SOURCE).
        /// Can be repeated.
        #[arg(short = 'x', long = "exclude", value_name = "PATTERN")]
        exclude: Vec<String>,
        /// Show what would happen without writing anything
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Print each file that is copied
        #[arg(short, long)]
        verbose: bool,
    },
    /// List snapshots with their size and the new data each one added
    #[command(alias = "ls")]
    List {
        /// Backup destination folder (holds the timestamped snapshots)
        dest: PathBuf,
    },
    /// Copy a file or folder out of a snapshot
    Restore {
        /// Backup destination folder (holds the timestamped snapshots)
        dest: PathBuf,
        /// Snapshot name (e.g. 2026-12-19-213000) or "latest"
        snapshot: String,
        /// Path inside the snapshot ("." for everything)
        path: PathBuf,
        /// Where to put it (if an existing folder, the item is placed inside it)
        target: PathBuf,
        /// Overwrite the target if it exists
        #[arg(short, long)]
        force: bool,
    },
    /// Show files added (+), modified (M) and deleted (-) between two snapshots
    Diff {
        /// Backup destination folder (holds the timestamped snapshots)
        dest: PathBuf,
        /// Older snapshot (default: second newest)
        older: Option<String>,
        /// Newer snapshot (default: newest)
        newer: Option<String>,
    },
    /// Thin old snapshots: keep all from the last 24h, one per day for 30 days,
    /// one per week after that. The newest snapshot is never removed.
    Prune {
        /// Backup destination folder (holds the timestamped snapshots)
        dest: PathBuf,
        /// List the snapshots that would be removed without deleting anything
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Run jobs from the config file now (all enabled jobs, or the ones named)
    Run {
        /// Job names to run (default: every enabled job)
        jobs: Vec<String>,
    },
    /// Show each configured job's last and next backup
    Status,
    /// Create, check or locate the config file
    Config {
        #[command(subcommand)]
        action: ConfigCmd,
    },
    /// Delete one snapshot
    Delete {
        /// Backup destination folder (holds the timestamped snapshots)
        dest: PathBuf,
        /// Snapshot name (e.g. 2026-12-19-213000) or "latest"
        snapshot: String,
    },
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Write an example config file to edit
    Init {
        /// Overwrite an existing config file
        #[arg(short, long)]
        force: bool,
    },
    /// Check the config file for errors and summarize its jobs
    Check,
    /// Print the config file's location
    Path,
}

fn main() -> ExitCode {
    bit::util::exit_quietly_on_broken_pipe();
    let cli = Cli::parse();
    let config_path = config::resolve_path(cli.config.as_deref());
    let result = match cli.cmd {
        Cmd::Backup { source, dest, exclude, dry_run, verbose } => {
            let opts = backup::Options { excludes: exclude, dry_run, verbose };
            backup::run(&source, &dest, &opts).map(|stats| {
                if stats.errors > 0 {
                    eprintln!("bit: finished with {} error(s); see warnings above", stats.errors);
                    return false;
                }
                true
            })
        }
        Cmd::List { dest } => ops::list(&dest).map(|_| true),
        Cmd::Restore { dest, snapshot, path, target, force } => {
            ops::restore(&dest, &snapshot, &path, &target, force).map(|_| true)
        }
        Cmd::Diff { dest, older, newer } => {
            ops::diff(&dest, older.as_deref(), newer.as_deref()).map(|_| true)
        }
        Cmd::Prune { dest, dry_run } => prune::run(&dest, dry_run).map(|(removed, total)| {
            let verb = if dry_run { "would prune" } else { "pruned" };
            println!("bit: {verb} {removed} of {total} snapshot(s)");
            true
        }),
        Cmd::Delete { dest, snapshot } => prune::delete(&dest, &snapshot).map(|_| true),
        Cmd::Run { jobs } => {
            config::load(&config_path).and_then(|cfg| schedule::run_now(&cfg, &jobs))
        }
        Cmd::Status => config::load(&config_path).map(|cfg| {
            println!("config: {}\n", config_path.display());
            schedule::print_status(&cfg);
            true
        }),
        Cmd::Config { action } => match action {
            ConfigCmd::Init { force } => config::init(&config_path, force).map(|_| {
                println!("bit: wrote {}", config_path.display());
                println!("bit: edit it, then check it with `bit config check`");
                true
            }),
            ConfigCmd::Check => config::load(&config_path).map(|cfg| {
                println!("bit: {} is valid: {} job(s)", config_path.display(), cfg.jobs.len());
                for j in &cfg.jobs {
                    let warn = if !j.source_path().is_dir() {
                        "  (warning: source not found)"
                    } else if !schedule::dest_available(j) {
                        "  (warning: destination not available)"
                    } else {
                        ""
                    };
                    println!(
                        "  {} [{}] every {}: {} -> {}{}",
                        j.name,
                        if j.enabled { "enabled" } else { "paused" },
                        j.every,
                        j.source,
                        j.dest,
                        warn
                    );
                }
                true
            }),
            ConfigCmd::Path => {
                println!("{}", config_path.display());
                Ok(true)
            }
        },
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("bit: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
