//! The jobs config file (TOML).
//!
//! ```toml
//! [[job]]
//! name = "documents"
//! source = "~/Documents"
//! dest = "/Volumes/Backup/bit/documents"
//! every = "1h"
//! exclude = [".DS_Store", "node_modules/"]
//! ```

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default, rename = "job")]
    pub jobs: Vec<Job>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    /// Unique name, used by `bit run <name>` and in logs.
    pub name: String,
    /// Folder to back up (`~` is expanded).
    pub source: String,
    /// Destination folder; snapshots are created inside it.
    pub dest: String,
    /// Backup interval, e.g. "15m", "1h", "1d", "1h30m".
    #[serde(default = "default_every")]
    pub every: String,
    /// Exclude patterns (same syntax as `bit backup -x`).
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Thin old snapshots after each backup.
    #[serde(default = "yes")]
    pub prune: bool,
    /// Set to false to pause the job.
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn default_every() -> String {
    "1h".into()
}
fn yes() -> bool {
    true
}

impl Job {
    pub fn source_path(&self) -> PathBuf {
        expand(&self.source)
    }
    pub fn dest_path(&self) -> PathBuf {
        expand(&self.dest)
    }
    /// The backup interval. Always valid once the config has been loaded.
    pub fn interval(&self) -> Duration {
        parse_duration(&self.every).unwrap_or(Duration::from_secs(3600))
    }
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// Expand a leading `~` to the home directory.
pub fn expand(p: &str) -> PathBuf {
    if p == "~" {
        home()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home().join(rest)
    } else {
        PathBuf::from(p)
    }
}

/// `$XDG_CONFIG_HOME/bit/config.toml`, defaulting to `~/.config/bit/config.toml`.
pub fn default_path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
        .join("bit")
        .join("config.toml")
}

pub fn resolve_path(p: Option<&Path>) -> PathBuf {
    p.map(Path::to_path_buf).unwrap_or_else(default_path)
}

/// Parse an interval like "30s", "15m", "1h", "1d", "2w" or "1h30m".
pub fn parse_duration(s: &str) -> Result<Duration> {
    let s = s.trim();
    let mut total: u64 = 0;
    let mut num = String::new();
    let mut any = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else if c.is_whitespace() {
            continue;
        } else {
            if num.is_empty() {
                bail!("invalid interval {s:?} (examples: 30m, 1h, 1d, 1h30m)");
            }
            let n: u64 = num.parse().with_context(|| format!("invalid interval {s:?}"))?;
            num.clear();
            let mult = match c {
                's' => 1,
                'm' => 60,
                'h' => 3600,
                'd' => 86_400,
                'w' => 604_800,
                _ => bail!("invalid unit '{c}' in interval {s:?} (use s, m, h, d or w)"),
            };
            total = total.saturating_add(n.saturating_mul(mult));
            any = true;
        }
    }
    if !num.is_empty() {
        bail!("interval {s:?} is missing a unit (examples: 30m, 1h, 1d)");
    }
    if !any || total == 0 {
        bail!("interval {s:?} must be greater than zero");
    }
    Ok(Duration::from_secs(total))
}

/// Short human form of a number of seconds: "45s", "5m", "2h 10m", "3d 4h".
pub fn format_secs(secs: i64) -> String {
    let s = secs.max(0);
    let (d, h, m) = (s / 86_400, (s % 86_400) / 3600, (s % 3600) / 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{s}s"),
        (0, 0, m) => format!("{m}m"),
        (0, h, 0) => format!("{h}h"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, 0, _) => format!("{d}d"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

pub fn load(path: &Path) -> Result<Config> {
    let text = fs::read_to_string(path).with_context(|| {
        format!("cannot read config {} (create one with `bit config init`)", path.display())
    })?;
    let cfg: Config =
        toml::from_str(&text).with_context(|| format!("invalid config {}", path.display()))?;
    validate(&cfg).with_context(|| format!("invalid config {}", path.display()))?;
    Ok(cfg)
}

fn validate(cfg: &Config) -> Result<()> {
    let mut names = HashSet::new();
    for job in &cfg.jobs {
        if job.name.trim().is_empty() {
            bail!("a job has an empty name");
        }
        if !names.insert(job.name.as_str()) {
            bail!("duplicate job name {:?}", job.name);
        }
        if job.source.trim().is_empty() || job.dest.trim().is_empty() {
            bail!("job {:?}: source and dest are required", job.name);
        }
        parse_duration(&job.every).with_context(|| format!("job {:?}", job.name))?;
    }
    Ok(())
}

pub const EXAMPLE: &str = r#"# bit configuration
#
# Each [[job]] backs up one source folder into one destination folder.
# bit-service runs every enabled job on its interval; `bit run` runs them now.
#
#   name     unique name for the job (used by `bit run <name>` and in logs)
#   source   folder to back up (~ is expanded)
#   dest     backup destination; timestamped snapshots are created inside it.
#            Its parent folder must already exist, so a backup drive that
#            isn't plugged in is skipped instead of filling up your disk.
#   every    how often to back up: "15m", "1h", "1d", "1h30m"   (default "1h")
#   exclude  patterns to skip (same as `bit backup -x`)           (default none)
#   prune    thin old snapshots after each backup                 (default true)
#   enabled  false pauses the job                                 (default true)

[[job]]
name = "documents"
source = "~/Documents"
dest = "/Volumes/Backup/bit/documents"
every = "1h"
exclude = [".DS_Store", "node_modules/", "*.tmp"]
# Remove this line once source and dest are right for your machine:
enabled = false
"#;

/// Write the example config to `path`.
pub fn init(path: &Path, force: bool) -> Result<()> {
    if path.exists() && !force {
        bail!("{} already exists (use --force to overwrite)", path.display());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    fs::write(path, EXAMPLE).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("30s").unwrap().as_secs(), 30);
        assert_eq!(parse_duration("15m").unwrap().as_secs(), 900);
        assert_eq!(parse_duration("1h30m").unwrap().as_secs(), 5400);
        assert_eq!(parse_duration("1d").unwrap().as_secs(), 86_400);
        assert_eq!(parse_duration(" 2w ").unwrap().as_secs(), 1_209_600);
        assert!(parse_duration("").is_err());
        assert!(parse_duration("10").is_err());
        assert!(parse_duration("0m").is_err());
        assert!(parse_duration("5y").is_err());
        assert!(parse_duration("h").is_err());
    }

    #[test]
    fn format() {
        assert_eq!(format_secs(45), "45s");
        assert_eq!(format_secs(300), "5m");
        assert_eq!(format_secs(7800), "2h 10m");
        assert_eq!(format_secs(3 * 86_400 + 4 * 3600), "3d 4h");
    }

    #[test]
    fn example_parses() {
        let cfg: Config = toml::from_str(EXAMPLE).unwrap();
        validate(&cfg).unwrap();
        assert_eq!(cfg.jobs.len(), 1);
        assert!(!cfg.jobs[0].enabled);
        assert!(cfg.jobs[0].prune);
    }

    #[test]
    fn rejects_bad_configs() {
        let dup = "[[job]]\nname='a'\nsource='/x'\ndest='/y'\n[[job]]\nname='a'\nsource='/x'\ndest='/z'\n";
        assert!(validate(&toml::from_str(dup).unwrap()).is_err());
        let typo = "[[job]]\nname='a'\nsource='/x'\ndest='/y'\nevrey='1h'\n";
        assert!(toml::from_str::<Config>(typo).is_err());
        let bad_every = "[[job]]\nname='a'\nsource='/x'\ndest='/y'\nevery='soon'\n";
        assert!(validate(&toml::from_str(bad_every).unwrap()).is_err());
    }

    #[test]
    fn tilde() {
        assert_eq!(expand("~/a"), home().join("a"));
        assert_eq!(expand("/abs"), PathBuf::from("/abs"));
    }
}
