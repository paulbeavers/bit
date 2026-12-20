//! bit — Time Machine–style snapshot backups.
//!
//! Each backup creates a timestamped folder in the destination that looks like
//! a complete copy of the source. Files that have not changed since the previous
//! snapshot are hard-linked to it, so they take no extra space; only new or
//! modified files are copied.

mod backup;
mod ops;
mod prune;
mod store;
mod util;

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "bit", version, about = "Time Machine-style snapshot backups")]
struct Cli {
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
    /// Delete one snapshot
    Delete {
        /// Backup destination folder (holds the timestamped snapshots)
        dest: PathBuf,
        /// Snapshot name (e.g. 2026-12-19-213000) or "latest"
        snapshot: String,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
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
        Cmd::Prune { dest, dry_run } => prune::run(&dest, dry_run).map(|_| true),
        Cmd::Delete { dest, snapshot } => prune::delete(&dest, &snapshot).map(|_| true),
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
