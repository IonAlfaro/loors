#!/usr/bin/env bash
# The answer names the function and its file, and nothing was changed.
diff -rq --exclude=__pycache__ "$1/shop" "$TASK_DIR/workspace/shop" >/dev/null && grep -q "loyalty_rebate" "$2" && grep -q "rules.py" "$2"
