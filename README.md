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

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/paulbeavers/bit/main/install.sh | sh
```

This installs prebuilt `bit` and `bit-service` programs for macOS (Apple silicon
and Intel) or Linux (x86_64 and arm64, any distribution) into `~/.local/bin`,
after verifying the download's checksum. No sudo or Rust needed. Run it again to
upgrade; if the background service is running from there, it is restarted.

```sh
# a specific version, or another folder
curl -fsSL https://raw.githubusercontent.com/paulbeavers/bit/main/install.sh | sh -s -- --version v0.1.0 --dir ~/bin

# remove the service and programs (keeps your config and backups)
curl -fsSL https://raw.githubusercontent.com/paulbeavers/bit/main/install.sh | sh -s -- --uninstall
```

### Build from source

Needs Rust 1.99 or later.

```sh
cargo install --path .       # installs bit and bit-service to ~/.cargo/bin
cargo build --release        # or build only: target/release/{bit,bit-service}
```

### Making a release

Set `version` in `Cargo.toml`, commit, then push a matching tag
(`git tag v0.1.0 && git push origin v0.1.0`). GitHub Actions tests, builds and
publishes the release.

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

## Scheduled backups: config file + bit-service

List your backup jobs in a config file, then let `bit-service` run them on
their intervals in the background.

```sh
bit config init           # writes ~/.config/bit/config.toml (an example to edit)
bit config check          # validate it and show each job
bit run                   # run every enabled job now (or: bit run documents)
bit status                # last and next backup for each job

bit-service install       # start the background service (and at every login);
                          # creates the example config first if there is none
bit-service status        # is it running? + job table
bit-service logs          # recent log lines
bit-service uninstall     # stop and remove it
bit-service run           # run the scheduler in the foreground instead
```

All commands take `-c/--config FILE` to use a different config file.

### Config file

```toml
[[job]]
name = "documents"                    # unique; used by `bit run <name>` and in logs
source = "~/Documents"                # ~ is expanded
dest = "/Volumes/Backup/bit/documents"
every = "1h"                          # 30s, 15m, 1h, 1d, 1w, 1h30m ... (default 1h)
exclude = [".DS_Store", "node_modules/", "*.tmp"]   # optional
prune = true                          # thin old snapshots after each backup (default)
enabled = true                        # false pauses the job (default true)

[[job]]
name = "projects"
source = "~/gitwork"
dest = "/Volumes/Backup/bit/projects"
every = "30m"
exclude = ["target/", "node_modules/"]
```

How the service behaves:

- A job is due `every` after its newest snapshot, so restarting the service
  or the computer doesn't trigger extra backups. A job that has never run is
  due right away.
- The config is reloaded within about 5 seconds of the file changing. If an edit
  breaks the file, the error is logged and the previous config stays in use.
- **Unplugged drives:** a job is skipped while the *parent* of its `dest`
  folder doesn't exist (e.g. `/Volumes/Backup` while the drive is out). That
  is logged once, and the backup runs as soon as the drive appears. This also
  keeps backups from going to the internal disk by mistake.
- A failed job is retried after `every` or 5 minutes, whichever is sooner.
- Jobs run one at a time, at low CPU and I/O priority.

### File locations

| What | macOS | Linux |
|---|---|---|
| Config file | `~/.config/bit/config.toml` | `~/.config/bit/config.toml` |
| Service definition | `~/Library/LaunchAgents/local.bit.service.plist` (launchd agent) | `~/.config/systemd/user/bit-service.service` (systemd user unit) |
| Service log | `~/Library/Logs/bit-service.log` | systemd journal (`journalctl --user -u bit-service`) |
| Programs (`install.sh`) | `~/.local/bin/bit`, `~/.local/bin/bit-service` | `~/.local/bin/bit`, `~/.local/bin/bit-service` |
| Programs (`cargo install`) | `~/.cargo/bin/bit`, `~/.cargo/bin/bit-service` | `~/.cargo/bin/bit`, `~/.cargo/bin/bit-service` |

- If `XDG_CONFIG_HOME` is set, the config file is `$XDG_CONFIG_HOME/bit/config.toml`
  (and on Linux the unit goes in `$XDG_CONFIG_HOME/systemd/user/`).
- `bit config path` prints the config location in use. Any command accepts
  `-c/--config FILE` for a different file. `bit-service install -c FILE` saves that
  path into the service.
- `bit-service install` creates the example config if none exists.
- `bit-service logs` shows the log on either platform.
- Add the programs' folder to your `PATH` to run `bit` and `bit-service` by name.

### Platform notes

- **macOS:** installs a launchd agent (`~/Library/LaunchAgents/local.bit.service.plist`)
  with its log at `~/Library/Logs/bit-service.log`. macOS privacy protection stops
  background programs from reading Documents, Desktop, Downloads and similar
  folders. If the log shows "Operation not permitted", add your `bit-service` program
  under System Settings → Privacy & Security → Full Disk Access.
- **Linux:** installs a systemd user service (`~/.config/systemd/user/bit-service.service`);
  logs go to the journal (`bit-service logs`, or `journalctl --user -u bit-service`).
  To keep backing up while logged out: `loginctl enable-linger $USER`.

## License

[MIT](LICENSE)
