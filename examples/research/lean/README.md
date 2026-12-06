# Lean research loop (example)

A research harness for formal mathematics, built on the *Research loop* template.

- `Dockerfile` — Lean 4 + Mathlib image (`docker build -t loors-lean-mathlib .`; the build compiles Mathlib's cache, allow some minutes and several GB).
- `Statements.lean` — the theorems to prove (`sorry` placeholders). Statements must not change.
- `check.py <attempt-dir>` — the independent verifier: compares statements, forbids `axiom|native_decide|unsafe|opaque|implemented_by|extern`, compiles with `lake env lean` inside Docker, prints `#print axioms` per theorem and a final JSON line `{score, diagnostics}` (share of theorems proved without `sorryAx`).
- `lean-research.loors.json` — the harness: baseline of protected files → Parallel Map of attempts (agent + verifier) → Select best → Loop Guard with stagnation detection → human gate → notebook report PDF.
- `extract_mathlib_index.py` — builds `mathlib-lemmas.md`, a greppable list of real Mathlib lemma names and signatures. Put it in the workspace and tell the agent to `grep` it before using a lemma name. A `Knowledge Ingest` node pointed at it also makes it available to `search_knowledge`.

Run: `loors-cli run lean-research.loors.json -w <workspace with Statements.lean and check.py> -p "<question>" -b vulkan --timeout 10800`.

Other sources (papers, sequences) are best added as MCP servers (Settings → MCP) and recorded with `Knowledge Ingest`, which keeps URL, date and hash of every source.
