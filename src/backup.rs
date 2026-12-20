//! The backup engine: walk the source, hard-link unchanged files to the
//! previous snapshot, copy everything else.

use crate::store::{self, Lock, IN_PROGRESS, TS_FORMAT};
use crate::util::{copy_times, human};
use anyhow::{bail, Context, Result};
use chrono::Local;
use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::time::Instant;

pub struct Options {
    pub excludes: Vec<String>,
    pub dry_run: bool,
    pub verbose: bool,
}

#[derive(Default, Debug)]
pub struct Stats {
    pub files: u64,
    pub linked: u64,
    pub copied: u64,
    pub bytes_total: u64,
    pub bytes_copied: u64,
    pub dirs: u64,
    pub symlinks: u64,
    pub skipped: u64,
    pub errors: u64,
}

/// Run a backup of `source` into a new snapshot in `dest`.
pub fn run(source: &Path, dest: &Path, opts: &Options) -> Result<Stats> {
    let src_md = fs::metadata(source)
        .with_context(|| format!("cannot read source {}", source.display()))?;
    if !src_md.is_dir() {
        bail!("source is not a directory: {}", source.display());
    }
    fs::create_dir_all(dest).with_context(|| format!("cannot create {}", dest.display()))?;
    let source = source.canonicalize()?;
    let dest = dest.canonicalize()?;
    if dest.starts_with(&source) {
        bail!("destination {} is inside the source {}", dest.display(), source.display());
    }

    let _lock = Lock::acquire(&dest)?;
    let prev = store::latest(&dest)?;
    let stamp = Local::now().format(TS_FORMAT).to_string();
    let final_path = dest.join(&stamp);
    if final_path.exists() {
        bail!("snapshot {stamp} already exists; wait a second and try again");
    }

    let work = dest.join(IN_PROGRESS);
    if work.symlink_metadata().is_ok() && !opts.dry_run {
        crate::out!("bit: removing leftovers of an interrupted backup");
        store::remove_tree(&work)?;
    }

    match &prev {
        Some(p) => crate::out!("bit: previous snapshot {p}; unchanged files will be hard-linked"),
        None => crate::out!("bit: first snapshot; copying everything"),
    }
    crate::out!("bit: backing up {} -> {}", source.display(), final_path.display());

    let started = Instant::now();
    let mut b = Backup {
        opts,
        excludes: Excludes::new(&opts.excludes),
        stats: Stats::default(),
        // SAFETY: geteuid has no preconditions.
        as_root: unsafe { libc::geteuid() } == 0,
    };

    if !opts.dry_run {
        fs::create_dir(&work).with_context(|| format!("cannot create {}", work.display()))?;
    }
    let prev_root = prev.map(|p| dest.join(p));
    b.walk(&source, &work, prev_root.as_deref(), Path::new(""));

    if !opts.dry_run {
        b.apply_meta(&work, &src_md, false);
        fs::rename(&work, &final_path).context("finalizing snapshot")?;
        store::update_latest(&dest)?;
    }

    let s = &b.stats;
    crate::out!(
        "bit: {}{} files ({} copied, {}; {} hard-linked), {} dirs, {} symlinks in {:.1}s",
        if opts.dry_run { "dry run: " } else { "" },
        s.files,
        s.copied,
        human(s.bytes_copied),
        s.linked,
        s.dirs,
        s.symlinks,
        started.elapsed().as_secs_f64()
    );
    if s.skipped > 0 {
        crate::out!("bit: skipped {} special file(s) (sockets, devices, fifos)", s.skipped);
    }
    if !opts.dry_run {
        crate::out!("bit: done: {}", final_path.display());
    }
    Ok(b.stats)
}

struct Backup<'a> {
    opts: &'a Options,
    excludes: Excludes,
    stats: Stats,
    as_root: bool,
}

impl Backup<'_> {
    fn warn(&mut self, path: &Path, err: impl std::fmt::Display) {
        crate::err!("bit: warning: {}: {err}", path.display());
        self.stats.errors += 1;
    }

    /// Mirror `src_dir` into `dst_dir`. `prev_dir` is the same directory in the
    /// previous snapshot (if any); `rel` is the path relative to the source root.
    fn walk(&mut self, src_dir: &Path, dst_dir: &Path, prev_dir: Option<&Path>, rel: &Path) {
        let rd = match fs::read_dir(src_dir) {
            Ok(rd) => rd,
            Err(e) => return self.warn(src_dir, e),
        };
        let mut entries = Vec::new();
        for e in rd {
            match e {
                Ok(e) => entries.push(e),
                Err(e) => self.warn(src_dir, e),
            }
        }
        entries.sort_by_key(|e| e.file_name());

        for entry in entries {
            let name = entry.file_name();
            let src = entry.path();
            let rel = rel.join(&name);
            let md = match fs::symlink_metadata(&src) {
                Ok(md) => md,
                Err(e) => {
                    self.warn(&src, e);
                    continue;
                }
            };
            let ft = md.file_type();
            if self.excludes.matches(&name, &rel, ft.is_dir()) {
                continue;
            }
            let dst = dst_dir.join(&name);
            let prev = prev_dir.map(|p| p.join(&name));

            if ft.is_dir() {
                if !self.opts.dry_run {
                    if let Err(e) = fs::create_dir(&dst) {
                        self.warn(&dst, e);
                        continue;
                    }
                }
                self.walk(&src, &dst, prev.as_deref(), &rel);
                self.stats.dirs += 1;
                // Set permissions/times after the contents are written.
                if !self.opts.dry_run {
                    self.apply_meta(&dst, &md, false);
                }
            } else if ft.is_symlink() {
                self.symlink(&src, &dst, &md);
            } else if ft.is_file() {
                self.file(&src, &dst, prev.as_deref(), &md, &rel);
            } else {
                self.stats.skipped += 1;
                if self.opts.verbose {
                    crate::out!("  skipping special file {}", rel.display());
                }
            }
        }
    }

    fn symlink(&mut self, src: &Path, dst: &Path, md: &Metadata) {
        self.stats.symlinks += 1;
        if self.opts.dry_run {
            return;
        }
        let target = match fs::read_link(src) {
            Ok(t) => t,
            Err(e) => return self.warn(src, e),
        };
        if let Err(e) = std::os::unix::fs::symlink(&target, dst) {
            return self.warn(dst, e);
        }
        self.apply_meta(dst, md, true);
    }

    fn file(&mut self, src: &Path, dst: &Path, prev: Option<&Path>, md: &Metadata, rel: &Path) {
        self.stats.files += 1;
        self.stats.bytes_total += md.len();

        if let Some(prev) = prev {
            if self.unchanged(md, prev) {
                if self.opts.dry_run {
                    self.stats.linked += 1;
                    return;
                }
                // On failure (e.g. too many links) fall through and copy.
                if fs::hard_link(prev, dst).is_ok() {
                    self.stats.linked += 1;
                    return;
                }
            }
        }

        if self.opts.verbose {
            crate::out!("+ {}", rel.display());
        }
        if !self.opts.dry_run {
            if let Err(e) = fs::copy(src, dst) {
                let _ = fs::remove_file(dst);
                return self.warn(src, e);
            }
            self.apply_meta(dst, md, false);
        }
        self.stats.copied += 1;
        self.stats.bytes_copied += md.len();
    }

    /// A file is unchanged if the previous snapshot has a regular file with the
    /// same size, modification time (seconds) and permissions (and owner, when
    /// running as root, since a hard link shares all of these).
    fn unchanged(&self, md: &Metadata, prev: &Path) -> bool {
        let Ok(p) = fs::symlink_metadata(prev) else { return false };
        p.file_type().is_file()
            && p.len() == md.len()
            && p.mtime() == md.mtime()
            && (p.mode() & 0o7777) == (md.mode() & 0o7777)
            && (!self.as_root || (p.uid() == md.uid() && p.gid() == md.gid()))
    }

    /// Copy ownership (root only), permissions and timestamps from `md` to `path`.
    fn apply_meta(&mut self, path: &Path, md: &Metadata, is_link: bool) {
        if self.as_root {
            if let Err(e) = std::os::unix::fs::lchown(path, Some(md.uid()), Some(md.gid())) {
                self.warn(path, e);
            }
        }
        if !is_link {
            let perms = fs::Permissions::from_mode(md.mode() & 0o7777);
            if let Err(e) = fs::set_permissions(path, perms) {
                self.warn(path, e);
            }
        }
        if let Err(e) = copy_times(path, md, is_link) {
            self.warn(path, e);
        }
    }
}

/// Exclude patterns. `*` and `?` wildcards; a trailing `/` matches directories
/// only; a pattern containing `/` is matched against the path relative to the
/// source root, otherwise against the file name.
struct Excludes {
    pats: Vec<Pattern>,
}

struct Pattern {
    glob: Vec<u8>,
    dir_only: bool,
    anchored: bool,
}

impl Excludes {
    fn new(raw: &[String]) -> Self {
        let pats = raw
            .iter()
            .map(|p| {
                let dir_only = p.ends_with('/');
                let p = p.trim_end_matches('/');
                let anchored = p.contains('/');
                Pattern {
                    glob: p.trim_start_matches('/').as_bytes().to_vec(),
                    dir_only,
                    anchored,
                }
            })
            .collect();
        Excludes { pats }
    }

    fn matches(&self, name: &OsStr, rel: &Path, is_dir: bool) -> bool {
        self.pats.iter().any(|p| {
            if p.dir_only && !is_dir {
                return false;
            }
            let subject = if p.anchored { rel.as_os_str().as_bytes() } else { name.as_bytes() };
            glob(&p.glob, subject)
        })
    }
}

fn glob(p: &[u8], s: &[u8]) -> bool {
    match (p.first(), s.first()) {
        (None, None) => true,
        (Some(b'*'), _) => glob(&p[1..], s) || (!s.is_empty() && glob(p, &s[1..])),
        (Some(b'?'), Some(_)) => glob(&p[1..], &s[1..]),
        (Some(a), Some(b)) if a == b => glob(&p[1..], &s[1..]),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn glob_matching() {
        assert!(glob(b"*.log", b"app.log"));
        assert!(!glob(b"*.log", b"app.txt"));
        assert!(glob(b".DS_Store", b".DS_Store"));
        assert!(glob(b"file?.txt", b"file1.txt"));
        assert!(glob(b"*", b""));
        assert!(glob(b"build/*/out", b"build/x/out"));
    }

    #[test]
    fn excludes() {
        let ex = Excludes::new(&["node_modules/".into(), "*.tmp".into(), "src/gen".into()]);
        assert!(ex.matches(OsStr::new("node_modules"), Path::new("a/node_modules"), true));
        assert!(!ex.matches(OsStr::new("node_modules"), Path::new("node_modules"), false));
        assert!(ex.matches(OsStr::new("x.tmp"), Path::new("deep/x.tmp"), false));
        assert!(ex.matches(OsStr::new("gen"), Path::new("src/gen"), true));
        assert!(!ex.matches(OsStr::new("gen"), Path::new("other/gen"), true));
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bit-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn snapshots_share_unchanged_files() {
        let root = tmpdir("snap");
        let src = root.join("src");
        let dest = root.join("dest");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("same.txt"), "unchanged").unwrap();
        fs::write(src.join("sub/change.txt"), "v1").unwrap();
        fs::write(src.join("skip.tmp"), "x").unwrap();
        std::os::unix::fs::symlink("same.txt", src.join("link")).unwrap();

        let opts = Options { excludes: vec!["*.tmp".into()], dry_run: false, verbose: false };
        let s1 = run(&src, &dest, &opts).unwrap();
        assert_eq!((s1.copied, s1.linked, s1.errors), (2, 0, 0));

        std::thread::sleep(std::time::Duration::from_millis(1100));
        fs::write(src.join("sub/change.txt"), "version 2").unwrap();
        fs::write(src.join("new.txt"), "new").unwrap();
        let s2 = run(&src, &dest, &opts).unwrap();
        assert_eq!((s2.copied, s2.linked, s2.errors), (2, 1, 0));

        let snaps = store::snapshots(&dest).unwrap();
        assert_eq!(snaps.len(), 2);
        let (a, b) = (dest.join(&snaps[0]), dest.join(&snaps[1]));
        let ino = |p: PathBuf| fs::metadata(p).unwrap().ino();
        assert_eq!(ino(a.join("same.txt")), ino(b.join("same.txt")));
        assert_ne!(ino(a.join("sub/change.txt")), ino(b.join("sub/change.txt")));
        assert_eq!(fs::read_to_string(a.join("sub/change.txt")).unwrap(), "v1");
        assert_eq!(fs::read_to_string(b.join("sub/change.txt")).unwrap(), "version 2");
        assert!(!b.join("skip.tmp").exists());
        assert_eq!(fs::read_link(b.join("link")).unwrap(), Path::new("same.txt"));
        assert_eq!(fs::read_link(dest.join("Latest")).unwrap(), Path::new(&snaps[1]));

        fs::remove_dir_all(&root).unwrap();
    }
}
