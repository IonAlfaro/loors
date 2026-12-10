#!/usr/bin/env bash
# Prints release notes (Markdown) for TAG from the conventional-commit subjects
# since the previous tag. Usage: scripts/release-notes.sh v0.1.36
set -euo pipefail
tag="${1:?usage: release-notes.sh <tag>}"
prev=$(git describe --tags --abbrev=0 --match 'v*' "${tag}^" 2>/dev/null || true)
range="${prev:+$prev..}$tag"
subjects=$(git log --no-merges --format=%s "$range" | grep -vE '^chore(\(.*\))?: release ' || true)

section() { # title, regex of commit types
  local lines
  lines=$(grep -E "^($2)(\(.*\))?!?: " <<<"$subjects" | sed -E 's/^[a-z]+(\([^)]*\))?!?: //' | sed -E 's/^(.)/\u\1/' | sed 's/^/- /' || true)
  [ -n "$lines" ] && printf '### %s\n%s\n\n' "$1" "$lines"
  return 0
}

section "New" "feat"
section "Fixed" "fix"
section "Improved" "perf|refactor|style"
