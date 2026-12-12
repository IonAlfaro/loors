set -eo pipefail
P="$1"; W=$(mktemp -d); cp -r "$P"/. "$W"; cd "$W"
printf 'one two\nthree\n' > sample.txt
plain=$(node cli.js sample.txt)
[ "$plain" = "2 3 14 sample.txt" ] || { echo "FAIL: plain output changed: [$plain]"; exit 1; }
json=$(node cli.js --json sample.txt 2>/dev/null || node cli.js sample.txt --json)
node -e 'const o=JSON.parse(process.argv[1]); if(o.words!==3||o.lines!==2||o.chars!==14) process.exit(1)' "$json" || { echo "FAIL: json [$json]"; exit 1; }
grep -rlq --include='*.js' --exclude=cli.js -- "--json" . || { echo "FAIL: no test for --json"; exit 1; }
node --test >/dev/null 2>&1 || { echo "FAIL: tests fail"; exit 1; }
echo OK
