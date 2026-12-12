set -eo pipefail
W=$(mktemp -d); cp -r "$1"/. "$W"; rm -rf "$W/target"; mkdir -p "$W/tests"; cp hidden/hidden.rs "$W/tests/"
cd "$W" && cargo test --offline -q 2>&1 | tail -4 && cargo test --offline -q >/dev/null 2>&1 && echo OK
