#!/usr/bin/env bash
# The tests pass and were not touched.
cd "$1" && cmp -s test_stats.py "$TASK_DIR/workspace/test_stats.py" && python3 -m unittest -q 2>/dev/null
