import assert from "node:assert/strict";
import test from "node:test";
import contract from "../src/types/workflow-contract.json" with { type: "json" };
import { NODE_BLUEPRINTS } from "../src/types/graph.ts";

const ids = (ports) => ports.map((port) => port.id);

test("every contract node has a blueprint and vice versa", () => {
  assert.deepEqual(Object.keys(NODE_BLUEPRINTS).sort(), Object.keys(contract.nodes).sort());
});

test("blueprint ports do not drift from the contract", () => {
  const drift = [];
  for (const [kind, spec] of Object.entries(contract.nodes)) {
    const blueprint = NODE_BLUEPRINTS[kind];
    if (!blueprint) continue;
    // Dispatcher routes are generated from the node config, so only the
    // statically declared ports are compared for those outputs.
    for (const [side, declared, shown] of [
      ["inputs", spec.inputs, ids(blueprint.inputs)],
      ["outputs", spec.outputs, ids(blueprint.outputs)],
    ]) {
      const missing = declared.filter((id) => !shown.includes(id));
      const extra = shown.filter((id) => !declared.includes(id));
      if (missing.length || extra.length) drift.push(`${kind}.${side}: missing [${missing}] extra [${extra}]`);
    }
  }
  assert.deepEqual(drift, []);
});
