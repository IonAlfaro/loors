#!/usr/bin/env bash
# Five blocks have the same text: only the one of reports changed, and only its timeout.
cd "$1" && python3 - "$TASK_DIR/workspace/services.py" <<'PY'
import sys
start = open(sys.argv[1], newline="").read().replace("\r\n", "\n")
now = open("services.py", newline="").read().replace("\r\n", "\n")
before, name, after = start.partition('"reports": {')
sys.exit(now != before + name + after.replace('"timeout": 30', '"timeout": 90', 1))
PY
