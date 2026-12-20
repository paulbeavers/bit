//! bit — Time Machine–style snapshot backups.
//!
//! Each backup creates a timestamped folder in the destination that looks like
//! a complete copy of the source. Files that have not changed since the previous
//! snapshot are hard-linked to it, so they take no extra space; only new or
//! modified files are copied.
//!
//! Two binaries are built from this library:
//! - `bit`: interactive commands (backup, list, restore, config, ...)
//! - `bit-service`: the scheduler that runs configured jobs on their interval

pub mod util;

pub mod backup;
pub mod config;
pub mod ops;
pub mod prune;
pub mod schedule;
pub mod store;
