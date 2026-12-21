#!/bin/sh
# Installer for bit and bit-service (macOS and Linux).
#
#   curl -fsSL https://raw.githubusercontent.com/paulbeavers/bit/main/install.sh | sh
#
# With options:
#   curl -fsSL .../install.sh | sh -s -- --version v0.1.0 --dir ~/bin
#   curl -fsSL .../install.sh | sh -s -- --uninstall
#
# Environment: BIT_INSTALL_DIR (same as --dir), BIT_DOWNLOAD_URL (fetch the
# release files from another base URL, e.g. a mirror).

set -eu

REPO="paulbeavers/bit"
LABEL="local.bit.service"
UNIT="bit-service.service"

say() { printf '%s\n' "$*"; }
die() { printf 'install.sh: error: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

usage() {
    cat <<'EOF'
Install bit and bit-service.

Options:
  --version TAG   Install a specific release, e.g. v0.1.0 (default: latest)
  --dir DIR       Install into DIR (default: ~/.local/bin)
  --uninstall     Remove the service and programs; keeps config and backups
  -h, --help      Show this help
EOF
}

detect_target() {
    os=$(uname -s)
    arch=$(uname -m)
    case "$os" in
        Darwin) echo "macos-universal" ;;
        Linux)
            case "$arch" in
                x86_64 | amd64) echo "linux-x86_64" ;;
                aarch64 | arm64) echo "linux-arm64" ;;
                *) die "no prebuilt binary for Linux on $arch; build from source with cargo" ;;
            esac
            ;;
        *) die "unsupported system: $os (bit runs on macOS and Linux)" ;;
    esac
}

fetch() { # URL FILE
    if have curl; then
        curl -fsSL --retry 3 -o "$2" "$1"
    elif have wget; then
        wget -q -O "$2" "$1"
    else
        die "curl or wget is required"
    fi
}

sha256() { # FILE
    if have sha256sum; then
        sha256sum "$1" | cut -d ' ' -f 1
    elif have shasum; then
        shasum -a 256 "$1" | cut -d ' ' -f 1
    else
        die "sha256sum or shasum is required to verify the download"
    fi
}

service_file() {
    if [ "$(uname -s)" = Darwin ]; then
        echo "$HOME/Library/LaunchAgents/$LABEL.plist"
    else
        echo "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/$UNIT"
    fi
}

# True if the background service is installed and runs the copy in $dir.
service_uses_dir() {
    f=$(service_file)
    # The service file holds the real path, with symlinks resolved.
    real=$(cd "$dir" 2>/dev/null && pwd -P) || return 1
    [ -f "$f" ] && grep -qF "$real/bit-service" "$f"
}

restart_service() {
    if [ "$(uname -s)" = Darwin ]; then
        launchctl kickstart -k "gui/$(id -u)/$LABEL" >/dev/null 2>&1
    else
        systemctl --user try-restart "$UNIT" >/dev/null 2>&1
    fi
}

uninstall() {
    if service_uses_dir && [ -x "$dir/bit-service" ]; then
        "$dir/bit-service" uninstall
    elif [ -f "$(service_file)" ]; then
        say "Leaving the background service alone: it runs a copy outside $dir"
    fi
    removed=0
    for b in bit bit-service; do
        if [ -e "$dir/$b" ]; then
            rm -f "$dir/$b"
            say "Removed $dir/$b"
            removed=1
        fi
    done
    [ "$removed" = 1 ] || say "bit is not installed in $dir"
    say "Your config (${XDG_CONFIG_HOME:-$HOME/.config}/bit) and backups were not touched."
}

install() {
    target=$(detect_target)
    archive="bit-$target.tar.gz"
    if [ -n "${BIT_DOWNLOAD_URL:-}" ]; then
        base=${BIT_DOWNLOAD_URL%/}
    elif [ -n "$version" ]; then
        base="https://github.com/$REPO/releases/download/$version"
    else
        base="https://github.com/$REPO/releases/latest/download"
    fi

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 1' INT TERM HUP

    say "Downloading $base/$archive"
    fetch "$base/$archive" "$tmp/$archive" || die "download failed: $base/$archive"
    fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS" || die "download failed: $base/SHA256SUMS"

    want=$(awk -v f="$archive" '$2 == f { print $1 }' "$tmp/SHA256SUMS")
    [ -n "$want" ] || die "no checksum listed for $archive"
    got=$(sha256 "$tmp/$archive")
    [ "$want" = "$got" ] || die "checksum mismatch for $archive (expected $want, got $got)"

    tar -xzf "$tmp/$archive" -C "$tmp"
    mkdir -p "$dir"
    for b in bit bit-service; do
        cp "$tmp/$b" "$dir/.$b.new"
        chmod 755 "$dir/.$b.new"
    done
    # Check that the program runs here before replacing any existing copy.
    if ! new=$("$dir/.bit.new" --version); then
        rm -f "$dir/.bit.new" "$dir/.bit-service.new"
        die "the downloaded program does not run on this system"
    fi
    # Renaming is safe even while the old copy is running.
    for b in bit bit-service; do
        mv -f "$dir/.$b.new" "$dir/$b"
    done
    say "Installed $new to $dir"

    if service_uses_dir; then
        if restart_service; then
            say "Restarted the background service on the new version"
        else
            say "Could not restart the background service; run: $dir/bit-service install"
        fi
        return
    fi

    found=$(command -v bit || true)
    case ":$PATH:" in
        *":$dir:"*)
            if [ -n "$found" ] && [ "$found" != "$dir/bit" ]; then
                say ""
                say "Note: another copy comes first on your PATH: $found"
            fi
            ;;
        *)
            say ""
            say "$dir is not on your PATH. Add this line to your shell profile"
            say "(~/.zshrc for zsh, ~/.bashrc for bash), then open a new terminal:"
            say "  export PATH=\"$dir:\$PATH\""
            ;;
    esac
    say ""
    say "Next steps:"
    say "  bit --help              one-off backups"
    say "  bit config init         create a config file of backup jobs"
    say "  bit-service install     run those jobs in the background"
}

# Everything runs from main, so a partly downloaded script does nothing.
main() {
    version=""
    action=install
    dir=${BIT_INSTALL_DIR:-}
    while [ $# -gt 0 ]; do
        case "$1" in
            --version) [ $# -ge 2 ] || die "--version needs a value"; version=$2; shift 2 ;;
            --dir) [ $# -ge 2 ] || die "--dir needs a value"; dir=$2; shift 2 ;;
            --uninstall) action=uninstall; shift ;;
            -h | --help) usage; exit 0 ;;
            *) die "unknown option: $1 (try --help)" ;;
        esac
    done
    [ -n "${HOME:-}" ] || die "HOME is not set"
    dir=${dir:-$HOME/.local/bin}
    case "$dir" in
        /*) ;;
        *) dir="$PWD/$dir" ;;
    esac
    dir=${dir%/}
    "$action"
}

main "$@"
