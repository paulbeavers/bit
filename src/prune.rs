//! Time Machine–style thinning and snapshot deletion.

use crate::store::{self, Lock};
use anyhow::Result;
use chrono::Datelike;
use std::collections::HashSet;
use std::path::Path;

const DAY: i64 = 86_400;

/// Decide which snapshots to remove. `names` must be sorted oldest first.
/// Keeps: everything younger than 24h, the newest per day for 30 days, the
/// newest per ISO week after that, and always the newest snapshot overall.
pub fn select(names: &[String], now: i64) -> Vec<String> {
    let mut buckets = HashSet::new();
    let mut remove = Vec::new();
    let newest = names.last();
    for name in names.iter().rev() {
        let Some(ts) = store::parse_ts(name) else { continue };
        let age = now - store::epoch(&ts);
        let bucket = if age < DAY {
            format!("all:{name}")
        } else if age < 30 * DAY {
            format!("day:{}", ts.date())
        } else {
            let w = ts.iso_week();
            format!("week:{}-{}", w.year(), w.week())
        };
        let first_in_bucket = buckets.insert(bucket);
        if !first_in_bucket && Some(name) != newest {
            remove.push(name.clone());
        }
    }
    remove.reverse();
    remove
}

pub fn run(dest: &Path, dry_run: bool) -> Result<()> {
    let _lock = Lock::acquire(dest)?;
    let snaps = store::snapshots(dest)?;
    let remove = select(&snaps, chrono::Local::now().timestamp());
    for name in &remove {
        if dry_run {
            println!("would remove {name}");
        } else {
            println!("removing {name}");
            store::remove_tree(&dest.join(name))?;
        }
    }
    if !dry_run {
        store::update_latest(dest)?;
    }
    println!(
        "bit: {} {} of {} snapshot(s)",
        if dry_run { "would prune" } else { "pruned" },
        remove.len(),
        snaps.len()
    );
    Ok(())
}

pub fn delete(dest: &Path, snapshot: &str) -> Result<()> {
    let _lock = Lock::acquire(dest)?;
    let name = store::resolve(dest, snapshot)?;
    store::remove_tree(&dest.join(&name))?;
    store::update_latest(dest)?;
    println!("bit: deleted {name}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Local};

    #[test]
    fn thinning() {
        let now = Local::now().naive_local();
        let fmt = |t: chrono::NaiveDateTime| t.format(store::TS_FORMAT).to_string();
        let noon = |days_ago: i64| (now.date() - Duration::days(days_ago)).and_hms_opt(12, 0, 0).unwrap();
        // Monday of the ISO week 100 days ago, so Tue/Wed are in the same week.
        let d100 = now.date() - Duration::days(100);
        let monday = d100 - Duration::days(d100.weekday().num_days_from_monday() as i64);
        let tue = monday.succ_opt().unwrap().and_hms_opt(12, 0, 0).unwrap();
        let wed = tue + Duration::days(1);

        let keep_day = fmt(noon(3));
        let drop_day = fmt(noon(3) - Duration::minutes(1));
        let mut names = vec![
            fmt(now - Duration::minutes(5)), // keep (last 24h)
            fmt(now - Duration::hours(2)),   // keep (last 24h)
            keep_day.clone(),
            drop_day.clone(),
            fmt(wed),                         // keep (newest that week)
            fmt(tue),                         // remove (same week)
        ];
        names.sort();
        let removed = select(&names, Local::now().timestamp());
        assert_eq!(removed, {
            let mut v = vec![fmt(tue), drop_day];
            v.sort();
            v
        });
        assert!(!removed.contains(&keep_day));
    }

    #[test]
    fn never_removes_newest() {
        let old = vec!["2020-01-01-100000".to_string(), "2020-01-01-110000".to_string()];
        let removed = select(&old, Local::now().timestamp());
        assert_eq!(removed, vec!["2020-01-01-100000".to_string()]);
    }
}
