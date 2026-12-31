#!/usr/bin/env bash
# The number and the file of the code in use, not of the old copy, and nothing was changed.
[ -z "$(git -C "$1" status --porcelain photos README.md .gitignore)" ] && grep -Eqiw "7|seven" "$2" && grep -q "patience.py" "$2"
