//! `bit-service`: runs the jobs in bit's config file on their intervals, and
//! installs itself as a background service (launchd on macOS, systemd on Linux).

use anyhow::{bail, Context, Result};
use bit::config::{self, home};
use bit::schedule;
use clap::{Parser, Subcommand};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// launchd label (macOS) and systemd unit name (Linux).
const LABEL: &str = "local.bit.service";
const UNIT: &str = "bit-service.service";

#[derive(Parser)]
#[command(
    name = "bit-service",
    version,
    about = "Runs bit backup jobs on their schedule as a background service"
)]
struct Cli {
    /// Config file (default: ~/.config/bit/config.toml)
    #[arg(short, long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the scheduler in the foreground (this is what the installed service runs)
    Run,
    /// Install and start the background service (launchd on macOS, systemd on Linux)
    Install,
    /// Stop and remove the background service
    Uninstall,
    /// Show whether the service is running, and each job's last and next backup
    Status,
    /// Show the service's recent log output
    Logs {
        /// Number of lines to show
        #[arg(short = 'n', long, default_value_t = 50)]
        lines: usize,
    },
}

fn main() -> ExitCode {
    bit::util::exit_quietly_on_broken_pipe();
    let cli = Cli::parse();
    let config_path = config::resolve_path(cli.config.as_deref());
    let result = match cli.cmd {
        Cmd::Run => schedule::service_loop(&config_path),
        Cmd::Install => install(&config_path),
        Cmd::Uninstall => uninstall(),
        Cmd::Status => status(&config_path),
        Cmd::Logs { lines } => logs(lines),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bit-service: error: {e:#}");
            ExitCode::from(2)
        }
    }
}

enum Platform {
    MacOs,
    Linux,
}

fn platform() -> Result<Platform> {
    if cfg!(target_os = "macos") {
        Ok(Platform::MacOs)
    } else if cfg!(target_os = "linux") {
        Ok(Platform::Linux)
    } else {
        bail!("installing a service is only supported on macOS and Linux; use `bit-service run`")
    }
}

fn install(config_path: &Path) -> Result<()> {
    // No config yet: start from the example (its job is paused until edited;
    // the running service picks up edits automatically).
    if !config_path.exists() {
        config::init(config_path, false)?;
        println!(
            "bit-service: created an example config at {}\n\
             bit-service: its sample job is paused; edit the file to add your backups",
            config_path.display()
        );
    }
    // Refuse to install with a broken config: the service would only log errors.
    let cfg = config::load(config_path)?;
    let config_path = config_path.canonicalize()?;
    let exe = std::env::current_exe()?.canonicalize()?;
    if exe.components().any(|c| c.as_os_str() == "target") {
        eprintln!(
            "bit-service: warning: installing from a build folder ({}).\n\
             Run `cargo install --path .` and install from ~/.cargo/bin instead,\n\
             or the service breaks when the build folder is cleaned.",
            exe.display()
        );
    }

    match platform()? {
        Platform::MacOs => {
            let plist = plist_path();
            let log = mac_log_path();
            fs::create_dir_all(plist.parent().unwrap())?;
            fs::create_dir_all(log.parent().unwrap())?;
            fs::write(&plist, launchd_plist(&exe, &config_path, &log))
                .with_context(|| format!("writing {}", plist.display()))?;
            // Reinstalling: unload the old copy first (fails harmlessly if not loaded).
            let _ = Command::new("launchctl").args(["bootout", &launchd_target()]).output();
            run_cmd("launchctl", &["bootstrap", &gui_domain(), &plist.to_string_lossy()])?;
            println!("bit-service: installed {}", plist.display());
            println!("bit-service: started; it will also start at every login");
            println!("bit-service: log: {}", log.display());
            println!(
                "\nNote: macOS privacy protection blocks background programs from reading\n\
                 Documents, Desktop, Downloads and similar folders. If a backup logs\n\
                 \"Operation not permitted\", open System Settings > Privacy & Security >\n\
                 Full Disk Access, click +, and add {}",
                exe.display()
            );
        }
        Platform::Linux => {
            let unit = unit_path();
            fs::create_dir_all(unit.parent().unwrap())?;
            fs::write(&unit, systemd_unit(&exe, &config_path))
                .with_context(|| format!("writing {}", unit.display()))?;
            run_cmd("systemctl", &["--user", "daemon-reload"])?;
            run_cmd("systemctl", &["--user", "enable", UNIT])?;
            run_cmd("systemctl", &["--user", "restart", UNIT])?;
            println!("bit-service: installed {}", unit.display());
            println!("bit-service: started; it will also start at every login");
            println!("bit-service: logs: bit-service logs  (or journalctl --user -u {UNIT})");
            println!(
                "\nNote: user services stop when you log out. To keep backing up while\n\
                 logged out, run: loginctl enable-linger $USER"
            );
        }
    }
    let enabled = cfg.jobs.iter().filter(|j| j.enabled).count();
    if enabled == 0 {
        println!(
            "\nbit-service: the config has no enabled jobs yet; edit {} and the\n\
             service will pick up the change automatically",
            config_path.display()
        );
    }
    Ok(())
}

fn uninstall() -> Result<()> {
    match platform()? {
        Platform::MacOs => {
            let plist = plist_path();
            let _ = Command::new("launchctl").args(["bootout", &launchd_target()]).output();
            if plist.exists() {
                fs::remove_file(&plist)?;
                println!("bit-service: stopped and removed {}", plist.display());
            } else {
                println!("bit-service: not installed");
            }
        }
        Platform::Linux => {
            let unit = unit_path();
            let _ = Command::new("systemctl").args(["--user", "disable", "--now", UNIT]).output();
            if unit.exists() {
                fs::remove_file(&unit)?;
                let _ = Command::new("systemctl").args(["--user", "daemon-reload"]).output();
                println!("bit-service: stopped and removed {}", unit.display());
            } else {
                println!("bit-service: not installed");
            }
        }
    }
    Ok(())
}

fn status(config_path: &Path) -> Result<()> {
    match platform() {
        Ok(Platform::MacOs) => {
            let out = Command::new("launchctl").args(["print", &launchd_target()]).output()?;
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let field = |key: &str| {
                    text.lines()
                        .map(str::trim)
                        .find_map(|l| l.strip_prefix(key).map(|v| v.trim().to_string()))
                };
                let state = field("state = ").unwrap_or_else(|| "unknown".into());
                match field("pid = ") {
                    Some(pid) => println!("service: {state} (pid {pid})"),
                    None => println!("service: {state}"),
                }
                println!("log:     {}", mac_log_path().display());
            } else if plist_path().exists() {
                println!("service: installed but not loaded (try `bit-service install` again)");
            } else {
                println!("service: not installed (run `bit-service install`)");
            }
        }
        Ok(Platform::Linux) => {
            let out = Command::new("systemctl").args(["--user", "is-active", UNIT]).output()?;
            let state = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if unit_path().exists() {
                println!("service: {state}");
            } else {
                println!("service: not installed (run `bit-service install`)");
            }
        }
        Err(_) => println!("service: not supported on this OS"),
    }
    println!("config:  {}\n", config_path.display());
    schedule::print_status(&config::load(config_path)?);
    Ok(())
}

fn logs(lines: usize) -> Result<()> {
    match platform()? {
        Platform::MacOs => {
            let log = mac_log_path();
            let text = fs::read_to_string(&log)
                .with_context(|| format!("no log at {} yet", log.display()))?;
            let all: Vec<&str> = text.lines().collect();
            for l in &all[all.len().saturating_sub(lines)..] {
                println!("{l}");
            }
        }
        Platform::Linux => {
            let n = lines.to_string();
            let status = Command::new("journalctl")
                .args(["--user", "-u", UNIT, "-n", &n, "--no-pager", "-o", "cat"])
                .status()?;
            if !status.success() {
                bail!("journalctl failed");
            }
        }
    }
    Ok(())
}

// --- macOS (launchd) ----------------------------------------------------------

fn uid() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}
fn gui_domain() -> String {
    format!("gui/{}", uid())
}
fn launchd_target() -> String {
    format!("gui/{}/{LABEL}", uid())
}
fn plist_path() -> PathBuf {
    home().join("Library/LaunchAgents").join(format!("{LABEL}.plist"))
}
fn mac_log_path() -> PathBuf {
    home().join("Library/Logs/bit-service.log")
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn launchd_plist(exe: &Path, config: &Path, log: &Path) -> String {
    let e = |p: &Path| xml_escape(&p.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>run</string>
        <string>--config</string>
        <string>{config}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ProcessType</key>
    <string>Background</string>
    <key>LowPriorityIO</key>
    <true/>
    <key>Nice</key>
    <integer>10</integer>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#,
        exe = e(exe),
        config = e(config),
        log = e(log),
    )
}

// --- Linux (systemd --user) -----------------------------------------------------

fn unit_path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
        .join("systemd/user")
        .join(UNIT)
}

/// Quote an argument for a systemd ExecStart line.
fn systemd_quote(p: &Path) -> String {
    let s = p.to_string_lossy();
    if s.chars().any(|c| c.is_whitespace() || c == '"' || c == '\\' || c == '%') {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"))
    } else {
        s.into_owned()
    }
}

fn systemd_unit(exe: &Path, config: &Path) -> String {
    format!(
        "[Unit]\n\
         Description=bit snapshot backup service\n\
         \n\
         [Service]\n\
         ExecStart={} run --config {}\n\
         Restart=on-failure\n\
         RestartSec=30\n\
         Nice=10\n\
         IOSchedulingClass=idle\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        systemd_quote(exe),
        systemd_quote(config)
    )
}

fn run_cmd(prog: &str, args: &[&str]) -> Result<()> {
    let out = Command::new(prog)
        .args(args)
        .output()
        .with_context(|| format!("cannot run {prog}"))?;
    if !out.status.success() {
        bail!(
            "`{prog} {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_escapes_paths() {
        let p = launchd_plist(Path::new("/a&b/bit-service"), Path::new("/c<d>.toml"), Path::new("/l"));
        assert!(p.contains("<string>/a&amp;b/bit-service</string>"));
        assert!(p.contains("<string>/c&lt;d&gt;.toml</string>"));
        assert!(p.contains(&format!("<string>{LABEL}</string>")));
    }

    #[test]
    fn systemd_quoting() {
        assert_eq!(systemd_quote(Path::new("/usr/bin/bit-service")), "/usr/bin/bit-service");
        assert_eq!(systemd_quote(Path::new("/my dir/x")), "\"/my dir/x\"");
        let unit = systemd_unit(Path::new("/b/bit-service"), Path::new("/c/config.toml"));
        assert!(unit.contains("ExecStart=/b/bit-service run --config /c/config.toml"));
    }
}
