#!/usr/bin/env python3
"""Independent checker for the ECDLP research loop. Usage: python3 check.py <attempt-dir>

The attempt must contain solver.py with  solve(curve, G, n, Q) -> k  such that k*G == Q, where
`curve` is an ecc.Curve (use curve.add / curve.mul so group operations are counted), G has prime
order n and Q = k0*G for a SECRET random k0 drawn here, fresh on every run, so nothing can be
precomputed for it. Every instance runs in its own process with a time limit.

score = solved/total * (0.8 + 0.2 * min(1, sqrt(n) budget / group operations used)): correctness
counts most; the rest rewards generic-group efficiency (about sqrt(n) operations is the Pollard-rho
level; far fewer than that on a generic group is not possible, so fewer means structure was used).
Prints a final JSON line {score, diagnostics}."""
import json, math, os, secrets, subprocess, sys
from ecc import Curve

attempt = sys.argv[1]
ws = os.path.dirname(os.path.abspath(__file__))
TIME_LIMIT = int(os.environ.get("ECC_TIME_LIMIT", "30"))
MAX_ATTEMPT_BYTES = 400_000   # no precomputed tables

def finish(score, diagnostics):
    print(json.dumps({"score": round(score, 4), "diagnostics": diagnostics}))
    sys.exit(0)

folder = os.path.join(ws, attempt)
if not os.path.isfile(os.path.join(folder, "solver.py")):
    finish(0.0, [f"{attempt}/solver.py does not exist"])
size = sum(os.path.getsize(os.path.join(r, f)) for r, _, fs in os.walk(folder) for f in fs)
if size > MAX_ATTEMPT_BYTES:
    finish(0.0, [f"{attempt} is {size} bytes; precomputed tables are not allowed (limit {MAX_ATTEMPT_BYTES})"])

instances = json.load(open(os.path.join(ws, "instances.json")))
diagnostics, solved, eff = [], 0, []
for inst in instances:
    c = Curve(inst["p"], inst["a"], inst["b"])
    G, n = tuple(inst["G"]), inst["n"]
    k0 = 1 + secrets.randbelow(n - 1)
    Q = c.mul(k0, G)
    job = dict(inst, Q=list(Q))
    try:
        r = subprocess.run([sys.executable, "-I", os.path.join(ws, "runner.py"), folder, json.dumps(job)],
                           capture_output=True, text=True, timeout=TIME_LIMIT, cwd=ws)
        last = [l for l in r.stdout.splitlines() if l.startswith("{")]
        if not last:
            diagnostics.append(f"{inst['bits']} bits: no result ({(r.stderr or '').strip().splitlines()[-1:] })")
            continue
        out = json.loads(last[-1])
    except subprocess.TimeoutExpired:
        diagnostics.append(f"{inst['bits']} bits (n~2^{n.bit_length()}): timed out after {TIME_LIMIT}s")
        continue
    k = out["k"]
    if k is not None and Curve(inst["p"], inst["a"], inst["b"]).mul(k, G) == Q:
        solved += 1
        ratio = math.sqrt(n) / max(1, out["ops"])
        eff.append(min(1.0, ratio))
        diagnostics.append(f"{inst['bits']} bits (n~2^{n.bit_length()}): solved in {out['seconds']:.2f}s, {out['ops']} ops, {out['ops'] / math.sqrt(n):.2f} x sqrt(n)")
    else:
        diagnostics.append(f"{inst['bits']} bits (n~2^{n.bit_length()}): wrong answer")
frac = solved / len(instances)
efficiency = sum(eff) / len(eff) if eff else 0.0
print(f"solved {solved}/{len(instances)}; efficiency {efficiency:.2f}")
finish(frac * (0.8 + 0.2 * efficiency), diagnostics)
