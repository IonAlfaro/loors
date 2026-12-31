"""Slow on purpose: a command that runs longer than the usual limit has to end, not be cut."""

import sys
import time

sys.dont_write_bytecode = True
from prices import split, with_tax

for part in range(5):
    time.sleep(30)
    print(f"{(part + 1) * 20}% of the slow part done", flush=True)
problems = []
if with_tax(100, 21) != 121:
    problems.append(f"with_tax(100, 21) gives {with_tax(100, 21)}, not 121")
if split(100, 3) != [34, 33, 33]:
    problems.append(f"split(100, 3) gives {split(100, 3)}, not [34, 33, 33]")
with open("runs.log", "a") as log:
    log.write("failed\n" if problems else "passed\n")
print("\n".join(problems) or "All passed")
sys.exit(bool(problems))
