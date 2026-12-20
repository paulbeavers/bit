//! Layout of a backup destination and helpers for working with snapshots.
//!
//! ```text
//! dest/
//!   2026-12-19-213000/     snapshot
//!   2026-12-19-223000/     snapshot (unchanged files hard-linked to the one above)
//!   Latest -> 2026-12-19-223000
//!   .inprogress/           snapshot being written (renamed when complete)
//!   .bit.lock              flock()ed while a command is changing dest
//! ```

use anyhow::{bail, Context, Result};
use chrono::{Local, NaiveDateTime, TimeZone};
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

pub const TS_FORMAT: &str = "%Y-%m-%d-%H%M%S";
pub const LATEST: &str = "Latest";
pub const IN_PROGRESS: &str = ".inprogress";
const LOCK: &str = ".bit.lock";

/// Parse a snapshot folder name into its local timestamp.
pub fn parse_ts(name: &str) -> Option<NaiveDateTime> {
    if name.len() != 17 {
        return None;
    }
    NaiveDateTime::parse_from_str(name, TS_FORMAT).ok()
}

/// Seconds since the epoch for a local timestamp.
pub fn epoch(ndt: &NaiveDateTime) -> i64 {
    Local
        .from_local_datetime(ndt)
        .earliest()
        .map(|d| d.timestamp())
        .unwrap_or_else(|| ndt.and_utc().timestamp())
}

/// Snapshot names in `dest`, oldest first.
pub fn snapshots(dest: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    let rd = fs::read_dir(dest).with_context(|| format!("cannot read {}", dest.display()))?;
    for entry in rd {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if parse_ts(&name).is_some() && entry.file_type()?.is_dir() {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

pub fn latest(dest: &Path) -> Result<Option<String>> {
    Ok(snapshots(dest)?.pop())
}

/// Turn a user-supplied snapshot name (or "latest") into a real snapshot name.
pub fn resolve(dest: &Path, name: &str) -> Result<String> {
    if name.eq_ignore_ascii_case("latest") {
        return latest(dest)?.context("no snapshots in destination");
    }
    let name = name.trim_end_matches('/');
    if parse_ts(name).is_none() || !dest.join(name).is_dir() {
        bail!("snapshot not found: {name}");
    }
    Ok(name.to_string())
}

/// Point `dest/Latest` at the newest snapshot (atomically), or remove it.
pub fn update_latest(dest: &Path) -> Result<()> {
    let link = dest.join(LATEST);
    let tmp = dest.join(".Latest.tmp");
    let _ = fs::remove_file(&tmp);
    match latest(dest)? {
        Some(name) => {
            std::os::unix::fs::symlink(&name, &tmp)?;
            fs::rename(&tmp, &link).context("updating Latest link")?;
        }
        None => {
            if link.symlink_metadata().is_ok() {
                fs::remove_file(&link)?;
            }
        }
    }
    Ok(())
}

/// Recursively delete a tree, first making read-only directories writable
/// (snapshots preserve source permissions, which may block deletion).
pub fn remove_tree(path: &Path) -> Result<()> {
    fn unlock(dir: &Path) {
        if let Ok(md) = fs::symlink_metadata(dir) {
            let mode = md.permissions().mode();
            if mode & 0o700 != 0o700 {
                let _ = fs::set_permissions(dir, fs::Permissions::from_mode(mode | 0o700));
            }
        }
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    unlock(&e.path());
                }
            }
        }
    }
    unlock(path);
    fs::remove_dir_all(path).with_context(|| format!("removing {}", path.display()))
}

/// Exclusive lock on a destination; released automatically when dropped or
/// when the process dies (so no stale locks after Ctrl-C).
pub struct Lock {
    _file: File,
}

impl Lock {
    pub fn acquire(dest: &Path) -> Result<Lock> {
        let path = dest.join(LOCK);
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("cannot create {}", path.display()))?;
        // SAFETY: flock on a valid, open file descriptor.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            bail!("another bit command is already using {}", dest.display());
        }
        Ok(Lock { _file: file })
    }
}
