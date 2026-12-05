"""Runs ONE instance of an attempt's solver in its own process and prints a JSON line.
Called by check.py, never by the agent: python3 -I runner.py <attempt-dir> <instance-json>"""
import importlib.util, json, os, sys, time
# The harness's own files come first so that an attempt cannot shadow `ecc` with a lookalike.
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ecc import Curve

attempt, inst = sys.argv[1], json.loads(sys.argv[2])
spec = importlib.util.spec_from_file_location("solver", f"{attempt}/solver.py")
mod = importlib.util.module_from_spec(spec)
sys.path.append(attempt)
spec.loader.exec_module(mod)
curve = Curve(inst["p"], inst["a"], inst["b"])
t = time.time()
k = mod.solve(curve, tuple(inst["G"]), inst["n"], tuple(inst["Q"]))
print(json.dumps({"k": int(k) if k is not None else None, "seconds": time.time() - t, "ops": curve.ops}))
