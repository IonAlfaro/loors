#!/usr/bin/env bash
# Runs the agent on small tasks with a real model and checks each result.
#
#   evals/agent/run.sh <model> [task ...]
#   evals/agent/run.sh cloud::chatgpt::gpt-6-luna
#   evals/agent/run.sh ~/.local/share/loors/models/.../model.gguf fix-bug rename
#
# Each task is a folder with prompt.txt, a starting workspace/ and check.sh, which gets the
# finished workspace and the turn's events and exits 0 when the task is done. The agent runs
# through the ordinary CLI in full_auto, in a throw-away copy of the workspace, so nothing in
# the agent is special to this. Set LOORS to use another binary.
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
model="${1:?usage: run.sh <model> [task ...]}"
shift
loors="${LOORS:-$here/../../src-tauri/target/debug/loors}"
timeout="${EVAL_TIMEOUT:-600}"
[ -x "$loors" ] || { echo "No loors binary at $loors (cargo build --bin loors, or set LOORS)"; exit 2; }

tasks=("$@")
if [ ${#tasks[@]} -eq 0 ]; then
  for dir in "$here"/*/; do [ -f "$dir/check.sh" ] && tasks+=("$(basename "$dir")"); done
fi

# The agent uses the person's own data folder: a copy would renew the ChatGPT sign-in there and
# leave the real one naming a credential that no longer exists. Its sessions are kept under
# the throw-away workspaces, not under any project.
out="$(mktemp -d "${TMPDIR:-/tmp}/loors-eval.XXXXXX")"

passed=0
printf '%-10s %-6s %-11s %6s %6s\n' task result status tools secs
for task in "${tasks[@]}"; do
  dir="$here/$task"
  ws="$out/$task"
  cp -r "$dir/workspace" "$ws"
  git -C "$ws" init -q && git -C "$ws" add -A && git -C "$ws" -c user.name=eval -c user.email=eval@localhost commit -qm start
  start=$(date +%s)
  "$loors" agent -w "$ws" -m "$model" -p full_auto --jsonl --timeout "$timeout" \
    "$(cat "$dir/prompt.txt")" >"$out/$task.jsonl" 2>"$out/$task.err"
  find "$ws" -name __pycache__ -prune -exec rm -rf {} +
  secs=$(( $(date +%s) - start ))
  read -r status tools < <(python3 -c '
import json, sys
status, tools = "none", 0
for line in open(sys.argv[1]):
    try: event = json.loads(line)
    except ValueError: continue
    if event.get("type") == "tool_finished": tools += 1
    if event.get("type") == "turn_finished": status = event.get("status", "none")
print(status, tools)' "$out/$task.jsonl")
  if TASK_DIR="$dir" bash "$dir/check.sh" "$ws" "$out/$task.jsonl"; then
    result=pass; passed=$((passed + 1))
  else
    result=FAIL
  fi
  printf '%-10s %-6s %-11s %6s %6s\n' "$task" "$result" "$status" "$tools" "$secs"
done
echo "$passed/${#tasks[@]} passed. Workspaces and events: $out"
[ "$passed" -eq "${#tasks[@]}" ]
