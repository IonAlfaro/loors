"""Writes mathlib-lemmas.md: one line per theorem/lemma (name, signature, file) of the Mathlib
areas below, so a research agent can `grep` real lemma names instead of guessing them.

Run it inside the image built from ./Dockerfile:
  docker run --rm -v "<workspace>:/out" loors-lean-mathlib bash -lc "cd /mathlib4/Mathlib && python3 /out/extract_mathlib_index.py"
"""
import os
import re

AREAS = ["NumberTheory", "Algebra/BigOperators", "Analysis/MeanInequalities.lean", "Analysis/SpecialFunctions/Pow",
         "Data/Nat", "Data/Int", "Algebra/Order", "Algebra/GroupPower", "Tactic/Ring", "Tactic/Linarith", "Tactic/Omega"]
DECL = re.compile(r"^(?:@\[[^\]]*\]\s*)?(?:protected\s+|private\s+|nonrec\s+)*(theorem|lemma)\s+(\S+)(.*?)(?::=|\n\n)", re.S | re.M)

count = 0
with open("/out/mathlib-lemmas.md", "w", encoding="utf-8") as out:
    for area in AREAS:
        paths = [area] if area.endswith(".lean") else [os.path.join(r, f) for r, _, fs in os.walk(area) for f in fs if f.endswith(".lean")]
        for path in sorted(paths):
            if not os.path.exists(path):
                continue
            text = open(path, encoding="utf-8").read()
            for m in DECL.finditer(text):
                out.write(f"{m.group(1)} {m.group(2)} {' '.join(m.group(3).split())[:300]}  [Mathlib/{path}]\n")
                count += 1
print(count, "lemmas")
