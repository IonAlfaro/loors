#!/usr/bin/env bash
# It works, and it follows the three rules of AGENTS.md, which the request does not mention.
cd "$1" && [ "$(wc -l <CHANGES.txt)" -le 4 ] && tail -n 1 CHANGES.txt | grep -q "^- median: ." && python3 - <<'PY'
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, ".")
import stats

good = stats.median([5, 1, 3]) == 3 and stats.median([4, 1, 3, 2]) == 2.5
try:
    stats.median([])
    good = False
except ValueError as error:
    good = good and str(error) == "no values"
sys.exit(not (good and stats.__all__ == ["biggest", "median", "spread"]))
PY
