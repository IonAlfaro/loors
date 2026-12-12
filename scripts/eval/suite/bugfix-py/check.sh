set -eo pipefail
W=$(mktemp -d); cp -r "$1"/. "$W"; cp hidden/test_hidden.py "$W"/
cd "$W" && python3 -m unittest 2>&1 | tail -3
