"""Reads the events of a turn of Loors or opencode.

Writes the text of the last message to a file and prints how the turn ended and how many tools
it used.
"""

import json
import sys

status, tools, last, texts = "none", 0, None, {}
for line in open(sys.argv[1], encoding="utf-8", errors="replace"):
    try:
        event = json.loads(line)
    except ValueError:
        continue
    kind = event.get("type")
    part = event.get("part") or {}
    if kind == "token" and not event.get("is_thinking"):  # Loors, piece by piece
        last = event.get("message_id")
        texts[last] = texts.get(last, "") + event.get("token", "")
    elif kind == "text":  # opencode, whole
        last = part.get("messageID")
        texts[last] = texts.get(last, "") + part.get("text", "") + "\n"
    elif kind in ("tool_finished", "tool_use"):
        tools += 1
    elif kind == "turn_finished":
        status = event.get("status", "none")
    elif kind == "step_finish" and status != "error":
        status = "completed"
    elif kind == "error":
        status = "error"
with open(sys.argv[2], "w", encoding="utf-8") as answer:
    answer.write(texts.get(last, ""))
print(status, tools)
