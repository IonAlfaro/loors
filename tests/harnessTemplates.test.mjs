import assert from "node:assert/strict";
import test from "node:test";
import { parseWorkflowJson } from "../src/types/graph.ts";
import { HARNESS_TEMPLATES } from "../src/templates/harnesses.ts";

const HUMAN_KINDS = new Set(["human_gate"]);

for (const template of HARNESS_TEMPLATES) {
  const { id, nodes, edges } = template;
  const byId = new Map(nodes.map((node) => [node.id, node]));
  const out = (source) => edges.filter((edge) => edge.source === source);

  test(`${id}: passes the workflow contract`, () => {
    assert.doesNotThrow(() => parseWorkflowJson(JSON.stringify({ nodes, edges })));
  });

  test(`${id}: ids are unique, every edge joins existing nodes and every port has one edge`, () => {
    assert.equal(byId.size, nodes.length, "duplicate node id");
    const ports = edges.filter((edge) => edge.source !== "model").map((edge) => `${edge.source}:${edge.sourceHandle}`);
    assert.deepEqual(ports.filter((port, index) => ports.indexOf(port) !== index), []);
    for (const edge of edges) {
      assert.ok(byId.has(edge.source), `edge from unknown node ${edge.source}`);
      assert.ok(byId.has(edge.target), `edge to unknown node ${edge.target}`);
    }
  });

  test(`${id}: every node is reachable and has a way out, and no two overlap`, () => {
    const seen = new Set(["input", "model"]);
    for (const nodeId of seen) for (const edge of out(nodeId)) seen.add(edge.target);
    assert.deepEqual(nodes.map((node) => node.id).filter((nodeId) => !seen.has(nodeId)), []);
    const required = {
      loop_guard: ["retry", "exhausted"], condition: ["true", "false"], for_each: ["each", "done"],
      json_validator: ["valid", "invalid"], verifier: ["pass", "fail"], output: [], local_model: ["model_ref"],
    };
    for (const node of nodes) {
      const wired = out(node.id).map((edge) => edge.sourceHandle);
      for (const port of required[node.data.kind] ?? ["exec"]) {
        assert.ok(wired.includes(port), `${node.id}.${port} goes nowhere`);
      }
    }
    const places = nodes.map((node) => `${node.position.x},${node.position.y}`);
    assert.deepEqual(places.filter((place, index) => places.indexOf(place) !== index), []);
  });

  test(`${id}: runs without a person and survives a restart or a lost connection`, () => {
    for (const { id: nodeId, data } of nodes) {
      assert.ok(!HUMAN_KINDS.has(data.kind), nodeId);
      assert.equal(data.config.resumeSafe, true, nodeId);
      if (data.kind === "agent") assert.ok(data.config.retries >= 3, nodeId);
    }
  });

  test(`${id}: every variable and every resetEach names a node that exists`, () => {
    for (const { id: nodeId, data } of nodes) {
      if (data.config.resetEach) assert.equal(byId.get(data.config.resetEach)?.data.kind, "for_each", nodeId);
      const text = JSON.stringify(data.config);
      for (const [, kind, name] of text.matchAll(/\{\{(node|index):([A-Za-z_]+)/g)) {
        assert.ok(byId.has(name), `${nodeId} uses {{${kind}:${name}}}`);
        if (kind === "index") assert.equal(byId.get(name).data.kind, "for_each", nodeId);
      }
      // A field that a step does not promise would stop the run.
      for (const [, name, field] of text.matchAll(/\{\{node:([A-Za-z_]+)\.([a-z]+)/g)) {
        const source = byId.get(name).data;
        if (source.kind === "json_validator") {
          assert.ok(source.config.requiredKeys.split(", ").includes(field), `${nodeId}: ${name}.${field}`);
        }
      }
    }
  });
}

const find = (id) => HARNESS_TEMPLATES.find((template) => template.id === id);

test("software builder: only checked work is delivered, and unfinished work is not called finished", () => {
  const { nodes, edges } = find("software-builder");
  assert.deepEqual(edges.filter((edge) => edge.target === "done").map((edge) => `${edge.source}:${edge.sourceHandle}`), ["lastCheck:pass"]);
  for (const id of ["noPlan", "unfinished"]) {
    assert.equal(nodes.find((node) => node.id === id).data.config.result, "incomplete");
  }
  const config = (id) => nodes.find((node) => node.id === id).data.config;
  const command = config("architect").systemPrompt.match(/`((?:sh|cmd \/c) scripts[\\/]check\.(?:sh|cmd))`/)?.[1];
  assert.ok(command, "the architect names the check");
  assert.ok(config("build").systemPrompt.includes(command));
  for (const id of ["check", "fullCheck", "lastCheck"]) {
    assert.equal(config(id).command.replaceAll('"', ""), `${command} 2>&1`, "what compilers write to stderr is kept");
  }
});

test("software builder: a task is finished when somebody else saw it work", () => {
  const { nodes, edges } = find("software-builder");
  const into = (id) => edges.filter((e) => e.target === id).map((e) => `${e.source}:${e.sourceHandle}`);
  assert.deepEqual(into("log"), ["taskDone:true"]);
  assert.ok(into("repairs").includes("taskDone:false"));
  const prompt = (id) => nodes.find((n) => n.id === id).data.config.promptTemplate;
  assert.ok(prompt("repair").includes("{{agent_output"), "the repair engineer reads what the reviewer saw");
  const log = nodes.find((n) => n.id === "log").data.config.filePath;
  for (const id of ["logOpen", "progress"]) assert.equal(nodes.find((n) => n.id === id).data.config.filePath, log);
});

test("only the software builder's agents that try out the product may open local pages", () => {
  const allowed = (id) => find(id).nodes.filter((n) => n.data.config.allowLocalPages).map((n) => n.id).sort();
  assert.deepEqual(allowed("software-builder"), ["accept", "build", "critic", "inspect", "repair"]);
  assert.deepEqual(allowed("novelist"), []);
  for (const { data } of find("software-builder").nodes) {
    if (data.config.allowLocalPages) assert.ok(data.config.tools.includes("run_bg_cmd") && data.config.tools.includes("browser_action"));
  }
});

test("no template goes on with the last notes of a critic unsolved", () => {
  const next = (id, from, handle) => find(id).edges.filter((e) => e.source === from && e.sourceHandle === handle).map((e) => e.target);
  const notApproved = {
    novelist: { planGood: "planFix", outlineGood: "outlineFix", chapterGood: "revise", bookGood: "fixes" },
    "software-builder": { isComplete: "queueGaps", isExcellent: "queuePolish" },
  };
  for (const [id, verdicts] of Object.entries(notApproved)) {
    for (const [verdict, solver] of Object.entries(verdicts)) assert.deepEqual(next(id, verdict, "false"), [solver], verdict);
  }
});

test("novelist: a missing style guide is put in place before the plan is judged", () => {
  const { edges } = find("novelist");
  const goes = (source, handle, target) =>
    edges.some((e) => e.source === source && e.sourceHandle === handle && e.target === target);
  assert.ok(goes("style", "exec", "bible"));
  assert.ok(goes("bibleMissing", "true", "bibleRounds"));
  assert.ok(goes("bibleRounds", "retry", "bibleFix"));
  assert.ok(goes("bibleFix", "exec", "bible"));
  assert.ok(goes("bibleMissing", "false", "planEditor"));
  assert.ok(!goes("style", "exec", "planEditor"));
});

test("software builder: whoever tries the product does it on data of its own", () => {
  const prompt = (id) => find("software-builder").nodes.find((n) => n.id === id).data.config.systemPrompt;
  for (const id of ["build", "repair", "inspect", "accept", "critic"]) assert.match(prompt(id), /never does it on its real data/, id);
  // Empty screens hide what only shows with data, such as a calendar that is a list of raw dates.
  for (const id of ["build", "inspect", "accept", "critic"]) assert.match(prompt(id), /full of example data/, id);
  assert.match(prompt("architect"), /fills such a folder with example data/);
  assert.match(prompt("inspect"), /"Not verified" is never a problem/);
});

test("novelist: a chapter is written only from its own plan", () => {
  const { nodes, edges } = find("novelist");
  const into = (id) => edges.filter((e) => e.target === id).map((e) => `${e.source}:${e.sourceHandle}`).sort();
  assert.deepEqual(into("startDraft"), ["briefAgain:exhausted", "rightChapter:true"]);
  assert.equal(nodes.find((n) => n.id === "rightChapter").data.config.expression, "{{node:briefed.title}} == {{node:chapters.title}}");
});

test("novelist: a chapter's file is the last thing written, so an interrupted chapter is written again", () => {
  const { nodes, edges } = find("novelist");
  const chapterFile = nodes.find((node) => node.id === "publish").data.config.filePath;
  assert.equal(nodes.find((node) => node.id === "savedChapter").data.config.filePath, chapterFile);
  assert.deepEqual(edges.filter((edge) => edge.source === "publish").map((edge) => edge.target), ["chapters"]);
});
