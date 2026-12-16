#!/bin/sh
# Runs install.sh against a folder of release files, in a throw-away home:
#   scripts/test-install.sh <folder with the AppImage or .app.tar.gz>
set -eu
assets=$(cd "$1" && pwd)
script=$(cd "$(dirname "$0")" && pwd)/install.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/release" "$work/home"
cp "$assets"/*.AppImage "$assets"/*.app.tar.gz "$work/release/" 2>/dev/null || true
(
    cd "$work/release"
    if command -v sha256sum >/dev/null 2>&1; then sha256sum -- *; else shasum -a 256 -- *; fi >../sums
    mv ../sums SHA256SUMS.txt
)
run() {
    env HOME="$work/home" XDG_DATA_HOME="$work/home/.local/share" \
        LOORS_DOWNLOAD_URL="file://$work/release" sh "$script" "$@"
}
check() { "$@" || { echo "FAILED: $*" >&2; exit 1; }; }

run
check test -x "$work/home/.local/bin/loors"
check "$work/home/.local/bin/loors" --version
run # a second run updates in place
check test -x "$work/home/.local/bin/loors"

cp "$work/release/SHA256SUMS.txt" "$work/sums.good"
sed 's/^[0-9a-f]\{8\}/00000000/' "$work/sums.good" >"$work/release/SHA256SUMS.txt"
if run; then echo "FAILED: a wrong checksum was accepted" >&2; exit 1; fi
check test -x "$work/home/.local/bin/loors"

run --uninstall
check test ! -e "$work/home/.local/bin/loors"
echo "install.sh: ok"
