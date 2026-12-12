set -eo pipefail
P="$1"; test -f "$P/report.py" || { echo "FAIL: no report.py"; exit 1; }
W=$(mktemp -d); cp -r "$P"/. "$W"; cp hidden/sales.csv "$W/data/sales.csv"
out=$(cd "$W" && python3 report.py)
expected=$'Beta: 100.25\nAlpha: 21.50\nGamma: 7.12'
alt=$'Beta: 100.25\nAlpha: 21.50\nGamma: 7.13'
if [ "$out" = "$expected" ] || [ "$out" = "$alt" ]; then echo OK; else echo "FAIL: got [$out]"; exit 1; fi
