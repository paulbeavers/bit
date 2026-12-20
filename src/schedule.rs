//! Running configured jobs: once (`bit run`), on a schedule (`bit-service run`),
//! and reporting their state (`bit status`).

use crate::config::{self, format_secs, Config, Job};
use crate::{backup, prune, store, util};
use anyhow::{bail, Result};
use chrono::{Local, TimeZone};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};

/// How often the service checks the config file for edits while idle.
const CONFIG_POLL_SECS: i64 = 5;

/// Seconds since the epoch of the job's newest snapshot, if any.
pub fn last_backup(job: &Job) -> Option<i64> {
    let name = store::latest(&job.dest_path()).ok()??;
    store::parse_ts(&name).map(|t| store::epoch(&t))
}

/// When the job should next run (epoch seconds). Due now if it has never run.
pub fn next_due(job: &Job, now: i64) -> i64 {
    match last_backup(job) {
        Some(last) => last + job.interval().as_secs() as i64,
        None => now,
    }
}

/// The destination is usable if its parent folder exists. This keeps a backup
/// for an unplugged drive (e.g. /Volumes/Backup/...) from being written to the
/// internal disk instead.
pub fn dest_available(job: &Job) -> bool {
    let dest = job.dest_path();
    dest.is_dir() || dest.parent().map(|p| p.is_dir()).unwrap_or(false)
}

/// Back up one job now, then prune if the job asks for it.
pub fn run_job(job: &Job) -> Result<backup::Stats> {
    if !dest_available(job) {
        bail!("destination {} is not available (is the drive connected?)", job.dest_path().display());
    }
    let opts = backup::Options { excludes: job.exclude.clone(), dry_run: false, verbose: false };
    let stats = backup::run(&job.source_path(), &job.dest_path(), &opts)?;
    if job.prune {
        let (removed, _) = prune::run(&job.dest_path(), false)?;
        if removed > 0 {
            crate::out!("bit: pruned {removed} old snapshot(s)");
        }
    }
    Ok(stats)
}

/// Run the named jobs (or every enabled job) once. Returns false if any failed.
pub fn run_now(cfg: &Config, names: &[String]) -> Result<bool> {
    for n in names {
        if !cfg.jobs.iter().any(|j| &j.name == n) {
            bail!("no job named {n:?} in the config");
        }
    }
    let jobs: Vec<&Job> = if names.is_empty() {
        cfg.jobs.iter().filter(|j| j.enabled).collect()
    } else {
        cfg.jobs.iter().filter(|j| names.contains(&j.name)).collect()
    };
    if jobs.is_empty() {
        crate::out!("bit: no enabled jobs to run");
        return Ok(true);
    }
    let mut ok = true;
    for job in jobs {
        crate::out!("bit: === job {} ===", job.name);
        match run_job(job) {
            Ok(stats) if stats.errors == 0 => {}
            Ok(stats) => {
                crate::err!("bit: job {}: {} file error(s)", job.name, stats.errors);
                ok = false;
            }
            Err(e) => {
                crate::err!("bit: job {} failed: {e:#}", job.name);
                ok = false;
            }
        }
    }
    Ok(ok)
}

/// Print a table of jobs with their last and next backup.
pub fn print_status(cfg: &Config) {
    if cfg.jobs.is_empty() {
        println!("no jobs configured");
        return;
    }
    let now = Local::now().timestamp();
    let width = cfg.jobs.iter().map(|j| j.name.len()).max().unwrap_or(3).max(3);
    println!("{:<width$}  {:<7}  {:<27}  {:<20}  DEST", "JOB", "EVERY", "LAST BACKUP", "NEXT");
    for job in &cfg.jobs {
        let last = match last_backup(job) {
            Some(t) => {
                let when = Local.timestamp_opt(t, 0).single().map(|d| d.format("%Y-%m-%d %H:%M").to_string());
                format!("{} ({} ago)", when.unwrap_or_default(), format_secs(now - t))
            }
            None => "never".into(),
        };
        let next = if !job.enabled {
            "paused".to_string()
        } else if !dest_available(job) {
            "dest not available".to_string()
        } else {
            let due = next_due(job, now);
            if due <= now { "due now".to_string() } else { format!("in {}", format_secs(due - now)) }
        };
        println!(
            "{:<width$}  {:<7}  {:<27}  {:<20}  {}",
            job.name,
            job.every,
            last,
            next,
            job.dest_path().display()
        );
    }
}

/// The scheduler loop run by `bit-service run`. Never returns.
///
/// - Reloads the config within a few seconds of the file changing (a bad edit
///   keeps the old one).
/// - A job is due `every` after its newest snapshot, so restarts don't cause
///   extra backups.
/// - Unavailable destinations are checked once a minute and logged once.
/// - Failed jobs are retried after `every` or 5 minutes, whichever is sooner.
pub fn service_loop(config_path: &Path) -> ! {
    util::TIMESTAMPS.store(true, Ordering::Relaxed);
    crate::out!(
        "bit-service {} started (pid {}), config {}",
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        config_path.display()
    );

    let mut cfg: Option<Config> = None;
    let mut seen_mtime: Option<Option<SystemTime>> = None;
    let mut retry_at: HashMap<String, i64> = HashMap::new();
    let mut unavailable: HashSet<String> = HashSet::new();

    loop {
        let mtime = fs::metadata(config_path).and_then(|m| m.modified()).ok();
        if seen_mtime != Some(mtime) {
            seen_mtime = Some(mtime);
            match config::load(config_path) {
                Ok(c) => {
                    let enabled = c.jobs.iter().filter(|j| j.enabled).count();
                    crate::out!("config loaded: {} job(s), {} enabled", c.jobs.len(), enabled);
                    for j in c.jobs.iter().filter(|j| j.enabled) {
                        crate::out!("  [{}] every {}: {} -> {}", j.name, j.every, j.source, j.dest);
                    }
                    retry_at.clear();
                    unavailable.clear();
                    cfg = Some(c);
                }
                Err(e) => {
                    crate::err!("{e:#}");
                    if cfg.is_some() {
                        crate::err!("keeping the previous config until the file is fixed");
                    }
                }
            }
        }

        let now = Local::now().timestamp();
        let mut wake = now + 60;
        let mut ran = false;
        for job in cfg.iter().flat_map(|c| c.jobs.iter()).filter(|j| j.enabled) {
            if !dest_available(job) {
                if unavailable.insert(job.name.clone()) {
                    crate::out!(
                        "[{}] destination {} not available; will back up when it appears",
                        job.name,
                        job.dest_path().display()
                    );
                }
                continue;
            }
            if unavailable.remove(&job.name) {
                crate::out!("[{}] destination is available again", job.name);
            }

            let due = retry_at.get(&job.name).copied().unwrap_or_else(|| next_due(job, now));
            if due > now {
                wake = wake.min(due);
                continue;
            }

            crate::out!("[{}] starting backup", job.name);
            let every = job.interval().as_secs() as i64;
            match run_job(job) {
                Ok(stats) => {
                    retry_at.remove(&job.name);
                    crate::out!(
                        "[{}] finished: {} copied, {} hard-linked, {} error(s); next in {}",
                        job.name,
                        stats.copied,
                        stats.linked,
                        stats.errors,
                        job.every
                    );
                }
                Err(e) => {
                    let delay = every.min(300);
                    retry_at.insert(job.name.clone(), Local::now().timestamp() + delay);
                    crate::err!("[{}] failed: {e:#}; retrying in {}", job.name, format_secs(delay));
                }
            }
            ran = true;
        }

        // After running something, loop straight away to recompute due times.
        // Otherwise sleep until the next job is due (at most a minute, to
        // notice drives appearing and clock changes), checking the config
        // file every few seconds so edits take effect quickly.
        if !ran {
            let until = wake.min(Local::now().timestamp() + 60);
            loop {
                let left = until - Local::now().timestamp();
                if left <= 0 {
                    break;
                }
                std::thread::sleep(Duration::from_secs(left.min(CONFIG_POLL_SECS) as u64));
                let m = fs::metadata(config_path).and_then(|m| m.modified()).ok();
                if seen_mtime != Some(m) {
                    break;
                }
            }
        }
    }
}
