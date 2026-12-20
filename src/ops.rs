//! Read-only commands (list, diff) and restore.

use crate::store;
use crate::util::{copy_times, human, walk};
use anyhow::{bail, Context, Result};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, Metadata};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub fn list(dest: &Path) -> Result<()> {
    let snaps = store::snapshots(dest)?;
    if snaps.is_empty() {
        println!("no snapshots in {}", dest.display());
        return Ok(());
    }
    // Hard-linked files share an inode; counting each inode only the first
    // time we see it (oldest first) shows how much new data each snapshot added.
    let mut seen: HashSet<(u64, u64)> = HashSet::new();
    let mut on_disk = 0u64;
    println!("{:<19} {:>9} {:>10} {:>10}", "SNAPSHOT", "FILES", "SIZE", "NEW DATA");
    for s in &snaps {
        let (mut files, mut size, mut new) = (0u64, 0u64, 0u64);
        walk(&dest.join(s), &mut |_, md| {
            if md.is_file() {
                files += 1;
                size += md.len();
                if seen.insert((md.dev(), md.ino())) {
                    new += md.len();
                }
            }
        });
        on_disk += new;
        println!("{s:<19} {files:>9} {:>10} {:>10}", human(size), human(new));
    }
    println!("\n{} snapshot(s), {} of file data on disk", snaps.len(), human(on_disk));
    Ok(())
}

#[derive(PartialEq)]
enum Entry {
    File(u64, u64),
    Link(PathBuf),
    Dir,
    Other,
}

fn index(root: &Path) -> BTreeMap<PathBuf, Entry> {
    let mut map = BTreeMap::new();
    walk(root, &mut |rel, md| {
        let ft = md.file_type();
        let e = if ft.is_dir() {
            Entry::Dir
        } else if ft.is_symlink() {
            Entry::Link(fs::read_link(root.join(rel)).unwrap_or_default())
        } else if ft.is_file() {
            Entry::File(md.dev(), md.ino())
        } else {
            Entry::Other
        };
        map.insert(rel.to_path_buf(), e);
    });
    map
}

pub fn diff(dest: &Path, older: Option<&str>, newer: Option<&str>) -> Result<()> {
    let (a, b) = match (older, newer) {
        (Some(a), Some(b)) => (store::resolve(dest, a)?, store::resolve(dest, b)?),
        (Some(a), None) => (store::resolve(dest, a)?, store::resolve(dest, "latest")?),
        (None, _) => {
            let snaps = store::snapshots(dest)?;
            if snaps.len() < 2 {
                bail!("need at least two snapshots to diff");
            }
            (snaps[snaps.len() - 2].clone(), snaps[snaps.len() - 1].clone())
        }
    };
    let old = index(&dest.join(&a));
    let new = index(&dest.join(&b));

    let mut lines: Vec<(&PathBuf, char, bool)> = Vec::new();
    for (p, e) in &new {
        match old.get(p) {
            None => lines.push((p, '+', *e == Entry::Dir)),
            // Unchanged files are hard links (same inode); anything else changed.
            Some(o) if o != e => lines.push((p, 'M', *e == Entry::Dir)),
            _ => {}
        }
    }
    for (p, e) in &old {
        if !new.contains_key(p) {
            lines.push((p, '-', *e == Entry::Dir));
        }
    }
    lines.sort();

    println!("changes from {a} to {b}:");
    let count = |c| lines.iter().filter(|l| l.1 == c).count();
    for (p, c, is_dir) in &lines {
        println!("{c} {}{}", p.display(), if *is_dir { "/" } else { "" });
    }
    println!("{} added, {} modified, {} deleted", count('+'), count('M'), count('-'));
    Ok(())
}

pub fn restore(dest: &Path, snapshot: &str, path: &Path, target: &Path, force: bool) -> Result<()> {
    let snap = store::resolve(dest, snapshot)?;
    let rel = path.strip_prefix("/").unwrap_or(path);
    let from = dest.join(&snap).join(rel);
    let md = fs::symlink_metadata(&from)
        .with_context(|| format!("{} not found in snapshot {snap}", rel.display()))?;

    let mut to = target.to_path_buf();
    if to.is_dir() && rel != Path::new(".") && !rel.as_os_str().is_empty() {
        if let Some(name) = from.file_name() {
            to = to.join(name);
        }
    }
    if to.symlink_metadata().is_ok() && !force {
        bail!("{} already exists (use --force to overwrite)", to.display());
    }
    let n = copy_tree(&from, &to, &md)?;
    println!("bit: restored {n} item(s) from {snap}/{} to {}", rel.display(), to.display());
    Ok(())
}

/// Plain copy (never hard links, so restored files are independent of the backup).
fn copy_tree(from: &Path, to: &Path, md: &Metadata) -> Result<u64> {
    let ft = md.file_type();
    let mut count = 1;
    if ft.is_dir() {
        fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let emd = entry.metadata()?;
            count += copy_tree(&entry.path(), &to.join(entry.file_name()), &emd)?;
        }
        fs::set_permissions(to, fs::Permissions::from_mode(md.mode() & 0o7777))?;
    } else if ft.is_symlink() {
        if to.symlink_metadata().is_ok() {
            fs::remove_file(to)?;
        }
        std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
        return Ok(1);
    } else if ft.is_file() {
        if to.symlink_metadata().is_ok() {
            fs::remove_file(to)?;
        }
        fs::copy(from, to).with_context(|| format!("copying {}", from.display()))?;
    } else {
        return Ok(0);
    }
    copy_times(to, md, false)?;
    Ok(count)
}
