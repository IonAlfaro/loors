set -o pipefail
P="$1"; R="$2"
changed=$(diff -rq seed "$P" -x .loors 2>&1 | head -3)
[ -z "$changed" ] || { echo "FAIL: files changed: $changed"; exit 1; }
miss=""
grep -q "4" "$R" || miss="$miss attempts"
grep -Eqi "250" "$R" || miss="$miss 250ms"
grep -Eqi "doubl|2\^|2 \*\*|exponential|x2|×2" "$R" || miss="$miss doubling"
grep -Eqi "4 ?s|4000|4,000|cap|max" "$R" || miss="$miss cap"
grep -q "429" "$R" && grep -q "503" "$R" || miss="$miss statuses"
grep -q "ECONNRESET" "$R" || miss="$miss ECONNRESET"
[ -z "$miss" ] && echo OK || { echo "FAIL: reply misses:$miss"; exit 1; }
