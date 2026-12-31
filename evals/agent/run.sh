#!/usr/bin/env bash
# Runs an agent on small tasks with a real model and checks each result.
#
#   evals/agent/run.sh <model> [task ...]
#   evals/agent/run.sh cloud::chatgpt::gpt-6-luna
#   evals/agent/run.sh ~/.local/share/loors/models/.../model.gguf fix-bug rename
#   evals/agent/run.sh --times 3 --args "--attempts 3" <model>
#   evals/agent/run.sh --with opencode openai/gpt-6-luna
#
# Each task is a folder with prompt.txt, a starting workspace/, an optional setup.sh that makes
# the files that are too many or too odd to keep in git, and check.sh, which gets the finished
# workspace and the text of the agent's last message and exits 0 when the task is done. The agent
# runs through its ordinary CLI with every permission, in a throw-away copy of the workspace, so
# nothing in the agent is special to this.
#
# --with opencode gives the same tasks to opencode, to compare: use the same model in both, more
# than once. Set LOORS or OPENCODE to use another binary, and EVAL_TIMEOUT for the seconds a task
# may take.
set -uo pipefail

usage="usage: run.sh [--with loors|opencode] [--times n] [--args \"more options\"] <model> [task ...]"
here="$(cd "$(dirname "$0")" && pwd)"
agent=loors
times=1
extra=()
while [[ "${1:-}" == --* ]]; do
  case "$1" in
    --with) agent="${2:?$usage}" ;;
    --times) times="${2:?$usage}" ;;
    --args) read -ra extra <<<"${2:?$usage}" ;;
    *) echo "$usage"; exit 2 ;;
  esac
  shift 2
done
model="${1:?$usage}"
shift
limit="${EVAL_TIMEOUT:-900}"
case "$agent" in
  loors)
    program="${LOORS:-$here/../../src-tauri/target/debug/loors}"
    hint="cargo build --bin loors, or set LOORS" ;;
  opencode)
    program="${OPENCODE:-opencode}"
    hint="install it, or set OPENCODE" ;;
  *) echo "$usage"; exit 2 ;;
esac
command -v "$program" >/dev/null || { echo "No $agent at $program ($hint)"; exit 2; }

tasks=("$@")
if [ ${#tasks[@]} -eq 0 ]; then
  for dir in "$here"/*/; do [ -f "$dir/check.sh" ] && tasks+=("$(basename "$dir")"); done
fi
for task in "${tasks[@]}"; do
  [ -f "$here/$task/check.sh" ] || { echo "No task called $task"; exit 2; }
done

run_agent() { # workspace prompt
  if [ "$agent" = loors ]; then
    "$program" agent -w "$1" -m "$model" -p full_auto --jsonl --timeout "$limit" \
      ${extra[@]+"${extra[@]}"} "$2"
  else
    (cd "$1" && timeout "$limit" "$program" run --auto --archived --format json -m "$model" \
      ${extra[@]+"${extra[@]}"} "$2")
  fi
}

# Loors uses the person's own data folder: a copy would renew the ChatGPT sign-in there and
# leave the real one naming a credential that no longer exists. Its sessions are kept under
# the throw-away workspaces, not under any project.
out="$(mktemp -d "${TMPDIR:-/tmp}/$agent-eval.XXXXXX")"

passed=0
total=0
printf 'task\tresult\tstatus\ttools\tsecs\n' >"$out/results.tsv"
printf '%-14s %-6s %-11s %6s %6s\n' task result status tools secs
for ((round = 1; round <= times; round++)); do
  for task in "${tasks[@]}"; do
    dir="$here/$task"
    name="$task-$round"
    ws="$out/$name"
    cp -r "$dir/workspace" "$ws"
    [ -f "$dir/setup.sh" ] && (cd "$ws" && bash "$dir/setup.sh")
    git -C "$ws" init -q && git -C "$ws" add -A 2>/dev/null &&
      git -C "$ws" -c user.name=eval -c user.email=eval@localhost commit -qm start
    start=$(date +%s)
    run_agent "$ws" "$(cat "$dir/prompt.txt")" >"$out/$name.jsonl" 2>"$out/$name.err" </dev/null
    secs=$(($(date +%s) - start))
    find "$ws" -name __pycache__ -prune -exec rm -rf {} +
    read -r status tools < <(python3 "$here/read_turn.py" "$out/$name.jsonl" "$out/$name.answer")
    total=$((total + 1))
    if TASK_DIR="$dir" bash "$dir/check.sh" "$ws" "$out/$name.answer" >/dev/null 2>&1; then
      result=pass
      passed=$((passed + 1))
    else
      result=FAIL
    fi
    printf '%s\t%s\t%s\t%s\t%s\n' "$task" "$result" "$status" "$tools" "$secs" >>"$out/results.tsv"
    printf '%-14s %-6s %-11s %6s %6s\n' "$task" "$result" "$status" "$tools" "$secs"
  done
done
echo "$agent: $passed/$total passed. Workspaces, events and results.tsv: $out"
[ "$passed" -eq "$total" ]
