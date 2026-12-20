# bit

Time Machine–style snapshot backups for macOS and Linux, written in Rust.

Each backup creates a timestamped folder in the destination that looks like a
full copy of the source. Files that haven't changed since the previous snapshot
are **hard-linked** to it, so they take no extra disk space. Only new or changed
files are copied. Any snapshot can be deleted without affecting the others.

```
/Volumes/Backup/
  2026-12-19-213000/
  2026-12-19-223000/      unchanged files share disk blocks with the one above
  Latest -> 2026-12-19-223000
```

## Build

```sh
cargo build --release        # binary at target/release/bit
cargo install --path .       # or install to ~/.cargo/bin
```

## Usage

```sh
bit backup ~/Documents /Volumes/Backup/docs -x .DS_Store -x node_modules/
bit list    /Volumes/Backup/docs
bit diff    /Volumes/Backup/docs                      # newest two snapshots
bit restore /Volumes/Backup/docs latest notes/todo.txt ~/Desktop
bit prune   /Volumes/Backup/docs --dry-run
bit delete  /Volumes/Backup/docs 2026-12-19-213000
bit --help / bit <command> --help
```

| Command   | What it does |
|-----------|--------------|
| `backup`  | New snapshot. `-x/--exclude PATTERN` (repeatable, `*` `?` wildcards, trailing `/` = dirs only, a `/` inside = path relative to source), `-n/--dry-run`, `-v/--verbose`. |
| `list`    | Each snapshot's file count, apparent size, and the *new* data it added. |
| `diff`    | Files added (`+`), modified (`M`), deleted (`-`) between two snapshots. |
| `restore` | Copies a file/folder out of a snapshot (real copies, not links). `-f` to overwrite. |
| `prune`   | Thins like Time Machine: all from the last 24h, one per day for 30 days, one per week after. Never removes the newest. |
| `delete`  | Removes one snapshot. |

A file is treated as unchanged when its size, modification time and permissions
match the previous snapshot (also owner, when running as root). Snapshots are
written to `.inprogress/` and renamed when complete, so an interrupted backup
never leaves a half-finished snapshot. A lock stops two commands from changing
the same destination at once.

The destination filesystem must support hard links (APFS, HFS+, ext4, btrfs,
xfs, …). exFAT/FAT drives do not.

Schedule it with cron or launchd, e.g. hourly:
`0 * * * * /usr/local/bin/bit backup ~/Documents /Volumes/Backup/docs && /usr/local/bin/bit prune /Volumes/Backup/docs`
