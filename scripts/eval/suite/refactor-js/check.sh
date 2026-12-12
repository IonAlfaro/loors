set -eo pipefail
P="$1"
test -f "$P/validation.js" || { echo "FAIL: no validation.js"; exit 1; }
for f in users.js orders.js; do
  grep -Eq "require\(['\"]\./validation(\.js)?['\"]\)" "$P/$f" || { echo "FAIL: $f does not use validation.js"; exit 1; }
  if grep -q "\[\^\\\\s@\]" "$P/$f"; then echo "FAIL: $f still has its own regex"; exit 1; fi
done
W=$(mktemp -d); cp -r "$P"/. "$W"; mkdir -p "$W/hidden"; cp hidden/hidden.test.js "$W/hidden/"
cd "$W" && node --test --test-reporter=tap > result.tap 2>&1 && { grep -E "^# pass" result.tap; echo OK; } || { grep -E "^not ok|^# (pass|fail)" result.tap | head; exit 1; }
