#!/usr/bin/env bash
# It builds, build.py is the same, and only the wrong module changed.
cd "$1" && diff -q --strip-trailing-cr build.py "$TASK_DIR/workspace/build.py" &&
  [ "$(git status --porcelain --untracked-files=no | awk '{print $2}')" = catalogue/part_31.py ] &&
  python3 build.py
