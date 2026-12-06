#!/usr/bin/env python3
"""Independent checker: prints SCORE as the fraction of the protected theorems that
Solution.lean proves, with the *same statements*, no sorry and only standard axioms."""
import json, re, subprocess, sys, os

attempt = sys.argv[1]
ws = os.path.dirname(os.path.abspath(__file__))
norm = lambda s: re.sub(r"\s+", " ", s).strip()

def theorems(text):
    out = {}
    for m in re.finditer(r"theorem\s+(\w+)(.*?):=", text, re.S):
        out[m.group(1)] = norm(m.group(2))
    return out

want = theorems(open(os.path.join(ws, "Statements.lean"), encoding="utf-8").read())
path = os.path.join(ws, attempt, "Solution.lean")
diagnostics, proven = [], set()
if not os.path.isfile(path):
    print(json.dumps({"score": 0.0, "diagnostics": [f"{attempt}/Solution.lean does not exist"]}))
    sys.exit(0)
src = open(path, encoding="utf-8").read()
have = theorems(src)
ok_names = []
for name, stmt in want.items():
    if name not in have:
        diagnostics.append(f"{name}: missing")
    elif have[name] != stmt:
        diagnostics.append(f"{name}: the statement was changed")
    else:
        ok_names.append(name)
bad = re.findall(r"\b(axiom|native_decide|unsafe|opaque|implemented_by|extern)\b", re.sub(r"--.*", "", src))
if bad:
    diagnostics.append("forbidden: " + ", ".join(sorted(set(bad))))
    ok_names = []   # a file that cheats proves nothing; leftover sorry only costs that theorem (sorryAx)
if ok_names:
    probe = src + "\n" + "\n".join(f"#print axioms {n}" for n in ok_names) + "\n"
    tmp = "/tmp/Check.lean"
    open(tmp, "w", encoding="utf-8").write(probe)
    try:
        r = subprocess.run(["bash", "-lc", f"cd /mathlib4 && lake env lean {tmp}"], capture_output=True, text=True, timeout=900)
        out = r.stdout + r.stderr
    except subprocess.TimeoutExpired:
        out = "error: lean timed out"
    lines = src.count("\n")
    # an error anywhere inside a theorem's text disqualifies that theorem
    spans = {}
    for name in ok_names:
        m = re.search(rf"theorem\s+{name}\b", src)
        spans[name] = src[:m.start()].count("\n") + 1
    order = sorted(spans.items(), key=lambda kv: kv[1])
    def owner(line):
        cur = None
        for name, start in order:
            if start <= line:
                cur = name
        return cur
    failed = set()
    for m in re.finditer(r"Check\.lean:(\d+):\d+: error: (.*)", out):
        line = int(m.group(1))
        o = owner(line) if line <= lines + 1 else None
        if o: failed.add(o)
        diagnostics.append(f"line {line}: {m.group(2)[:200]}")
    for m in re.finditer(r"'(\w+)' depends on axioms: \[(.*?)\]", out, re.S):
        axioms = {a.strip() for a in m.group(2).split(",")}
        if not axioms <= {"propext", "Classical.choice", "Quot.sound"}:
            failed.add(m.group(1)); diagnostics.append(f"{m.group(1)}: uses {sorted(axioms)}")
    printed = set(re.findall(r"'(\w+)' (?:depends on axioms|does not depend on any axioms)", out))
    for n in ok_names:
        if n not in failed and n in printed:
            proven.add(n)
        elif n not in failed:
            diagnostics.append(f"{n}: not confirmed by Lean")
score = len(proven) / max(1, len(want))
print(f"proven: {sorted(proven)}")
print(json.dumps({"score": round(score, 4), "diagnostics": diagnostics[:12]}))
