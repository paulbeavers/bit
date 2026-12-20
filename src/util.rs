use std::fs::{self, FileTimes, Metadata};
use std::io;
use std::path::{Path, PathBuf};

/// Format a byte count for humans: 1.5 KB, 20.3 MB, ...
pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

/// Copy access/modification times from `md` onto `path`. With `nofollow`,
/// a symlink's own times are set rather than its target's.
pub fn copy_times(path: &Path, md: &Metadata, nofollow: bool) -> io::Result<()> {
    let times = FileTimes::new()
        .set_accessed(md.accessed()?)
        .set_modified(md.modified()?);
    if nofollow {
        fs::set_times_nofollow(path, times)
    } else {
        fs::set_times(path, times)
    }
}

/// Visit every entry under `root` (not following symlinks), passing the path
/// relative to `root` and its metadata.
pub fn walk(root: &Path, f: &mut dyn FnMut(&Path, &Metadata)) {
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let dir = root.join(&rel);
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) => {
                eprintln!("bit: warning: {}: {e}", dir.display());
                continue;
            }
        };
        for entry in rd.flatten() {
            let path = rel.join(entry.file_name());
            // DirEntry::metadata does not follow symlinks.
            let Ok(md) = entry.metadata() else { continue };
            if md.is_dir() {
                stack.push(path.clone());
            }
            f(&path, &md);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_sizes() {
        assert_eq!(human(0), "0 B");
        assert_eq!(human(1023), "1023 B");
        assert_eq!(human(1536), "1.5 KB");
        assert_eq!(human(5 * 1024 * 1024), "5.0 MB");
    }
}
