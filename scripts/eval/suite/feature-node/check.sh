set -eo pipefail
W=$(mktemp -d); cp -r "$1"/. "$W"; mkdir -p "$W/hidden"; cp hidden/hidden.test.js "$W/hidden/"
cd "$W"
n=$(ls test/*.js | wc -l); grep -l "applyCoupon" test/*.js >/dev/null || { echo "FAIL: no tests added for applyCoupon"; exit 1; }
node --test --test-reporter=tap test/*.js hidden/*.js > result.tap 2>&1 || { grep -E "^not ok|^# (pass|fail)" result.tap | head; exit 1; }
grep -E "^# (pass|fail)" result.tap | tr '\n' ' '; echo OK
