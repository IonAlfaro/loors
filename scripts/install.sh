#!/bin/sh
# Installs or updates Loors on Linux (x86_64, AppImage) and macOS (Apple Silicon).
#
#   curl -fsSL https://github.com/IonAlfaro/loors/releases/latest/download/install.sh | sh
#   ... | sh -s -- --uninstall
#
# Everything goes under your home folder; nothing needs root. Your data is never touched.
set -eu

# The release workflow fills in the public key that signs SHA256SUMS.txt.
PUBKEY="@LOORS_UPDATE_PUBKEY@"
BASE_URL="${LOORS_DOWNLOAD_URL:-https://github.com/IonAlfaro/loors/releases/latest/download}"

say() { printf '%s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

fetch() { # file name, destination
    curl -fsSL --retry 3 -o "$2" "$BASE_URL/$1" || die "could not download $BASE_URL/$1"
}

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    else
        shasum -a 256 "$1" | cut -d ' ' -f 1
    fi
}

verify_signature() { # folder holding SHA256SUMS.txt and its .sig
    case "$PUBKEY" in
        "" | @*) return 0 ;;
    esac
    if ! openssl pkeyutl -help 2>&1 | grep -q -- -rawin; then
        say "note: this openssl cannot check Ed25519 signatures; checking the SHA-256 only."
        return 0
    fi
    fetch SHA256SUMS.txt.sig "$1/SHA256SUMS.txt.sig"
    {
        # DER header of an Ed25519 public key, followed by the 32 key bytes.
        printf '\060\052\060\005\006\003\053\145\160\003\041\000'
        printf '%s' "$PUBKEY" | openssl base64 -d -A
    } >"$1/key.der"
    openssl pkeyutl -verify -pubin -keyform DER -inkey "$1/key.der" -rawin \
        -in "$1/SHA256SUMS.txt" -sigfile "$1/SHA256SUMS.txt.sig" >/dev/null 2>&1 ||
        die "the release signature does not match; nothing was installed"
}

download_release() { # asset suffix, work folder; sets ASSET
    fetch SHA256SUMS.txt "$2/SHA256SUMS.txt"
    verify_signature "$2"
    ASSET=$(awk -v suffix="$1" '
        { name = $2; sub(/^\*/, "", name) }
        substr(name, length(name) - length(suffix) + 1) == suffix { print name; exit }
    ' "$2/SHA256SUMS.txt")
    [ -n "$ASSET" ] || die "the latest release has no *$1 download"
    case "$ASSET" in
        */*) die "unexpected file name in the release: $ASSET" ;;
    esac
    say "Downloading $ASSET..."
    fetch "$ASSET" "$2/$ASSET"
    expected=$(awk -v name="$ASSET" '$2 == name || $2 == "*" name { print $1; exit }' "$2/SHA256SUMS.txt")
    [ "$(sha256_of "$2/$ASSET")" = "$expected" ] ||
        die "checksum mismatch for $ASSET; nothing was installed"
}

link_command() { # program inside the installed app
    mkdir -p "$HOME/.local/bin"
    if [ -e "$HOME/.local/bin/loors" ] && [ ! -L "$HOME/.local/bin/loors" ]; then
        say "note: $HOME/.local/bin/loors exists and is not a link; left as it is."
        return 0
    fi
    ln -sfn "$1" "$HOME/.local/bin/loors"
    case ":$PATH:" in
        *":$HOME/.local/bin:"*) ;;
        *) say "note: add $HOME/.local/bin to your PATH to run 'loors' from a terminal." ;;
    esac
}

check_linux_requirements() {
    missing=""
    for tool in bwrap secret-tool python3 prlimit; do
        command -v "$tool" >/dev/null 2>&1 || missing="$missing $tool"
    done
    if ! command -v fusermount >/dev/null 2>&1 && ! command -v fusermount3 >/dev/null 2>&1; then
        missing="$missing fusermount"
    fi
    [ -z "$missing" ] && return 0
    say "note: install these for every feature to work:$missing"
    say "      (packages: bubblewrap, libsecret-tools or libsecret, python3, util-linux, fuse)"
}

install_linux() {
    work=$1
    download_release .AppImage "$work"
    app_dir="$HOME/.local/opt/loors"
    app="$app_dir/Loors.AppImage"
    data="${XDG_DATA_HOME:-$HOME/.local/share}"
    mkdir -p "$app_dir" "$data/applications"
    chmod 755 "$work/$ASSET"
    # Copy next to the target first so a running Loors never sees a half-written file.
    cp "$work/$ASSET" "$app.new"
    chmod 755 "$app.new"
    mv -f "$app.new" "$app"
    link_command "$app"

    # The icon comes from the image itself; extracting it needs no FUSE. The folders are named by
    # size, so a version sort leaves the largest last (a plain one leaves 32x32).
    icon="utilities-terminal"
    if (cd "$work" && "$app" --appimage-extract 'usr/share/icons/hicolor/*/apps/*.png' >/dev/null 2>&1); then
        found=$(find "$work/squashfs-root/usr/share/icons" -name '*.png' 2>/dev/null | sort -V | tail -n 1)
        if [ -n "$found" ]; then
            cp "$found" "$app_dir/loors.png"
            icon="$app_dir/loors.png"
        fi
    fi
    cat >"$data/applications/loors.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Loors
Comment=Local-first AI agent and workflow studio
Exec="$app"
Icon=$icon
Terminal=false
Categories=Development;
DESKTOP
    check_linux_requirements
}

install_macos() {
    work=$1
    download_release .app.tar.gz "$work"
    mkdir -p "$work/unpacked" "$HOME/Applications"
    tar -xzf "$work/$ASSET" -C "$work/unpacked"
    [ -d "$work/unpacked/Loors.app/Contents/MacOS" ] || die "$ASSET does not contain Loors.app"
    rm -rf "$HOME/Applications/Loors.app"
    mv "$work/unpacked/Loors.app" "$HOME/Applications/Loors.app"
    link_command "$HOME/Applications/Loors.app/Contents/MacOS/loors"
}

uninstall() {
    case "$1" in
        Linux)
            app_dir="$HOME/.local/opt/loors"
            target="$app_dir/Loors.AppImage"
            rm -f "$target" "$app_dir/loors.png" "${XDG_DATA_HOME:-$HOME/.local/share}/applications/loors.desktop"
            rmdir "$app_dir" 2>/dev/null || true
            ;;
        Darwin)
            target="$HOME/Applications/Loors.app/Contents/MacOS/loors"
            rm -rf "$HOME/Applications/Loors.app"
            ;;
    esac
    if [ "$(readlink "$HOME/.local/bin/loors" 2>/dev/null || true)" = "$target" ]; then
        rm -f "$HOME/.local/bin/loors"
    fi
    say "Loors was removed. Your data and models were kept."
}

# Everything runs from here, so a truncated download executes nothing.
main() {
    system=$(uname -s)
    machine=$(uname -m)
    case "$system/$machine" in
        Linux/x86_64 | Darwin/arm64) ;;
        *) die "no Loors build for $system $machine" ;;
    esac
    [ -n "${HOME:-}" ] || die "HOME is not set"
    case "${1:-}" in
        --uninstall) uninstall "$system"; return 0 ;;
        "") ;;
        *) die "unknown option: $1" ;;
    esac
    command -v curl >/dev/null 2>&1 || die "curl is required"
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    if [ "$system" = Linux ]; then
        install_linux "$work"
    else
        install_macos "$work"
    fi
    say "Loors is installed. Open it from your applications, or run: loors"
}

main "$@"
