import assert from "node:assert/strict";
import test from "node:test";
import {
  CLOUD_REVIEW_STORAGE_KEY,
  TABS_STORAGE_KEY,
  harnessDocumentSignature,
  persistHarnessDraft,
} from "../src/store/harnessPersistence.ts";

const snapshot = {
  activeId: "tab-1",
  tabs: [{
    id: "tab-1",
    workflowName: "Example",
    savedLibraryName: null,
    dirty: true,
    nodes: [{ id: "n1", selected: false, data: { kind: "shell", status: "running", statusMessage: "Executing", config: { command: "echo hi" } } }],
    edges: [],
  }],
};

test("document signature ignores live execution and canvas selection", () => {
  const liveUpdate = structuredClone(snapshot);
  liveUpdate.tabs[0].nodes[0].selected = true;
  liveUpdate.tabs[0].nodes[0].data.status = "success";
  liveUpdate.tabs[0].nodes[0].data.statusMessage = "done";
  assert.equal(harnessDocumentSignature(snapshot, {}), harnessDocumentSignature(liveUpdate, {}));

  liveUpdate.tabs[0].nodes[0].data.config.command = "echo changed";
  assert.notEqual(harnessDocumentSignature(snapshot, {}), harnessDocumentSignature(liveUpdate, {}));
});

test("draft and cloud review state are persisted under their stable keys", () => {
  const values = new Map();
  const storage = { setItem: (key, value) => values.set(key, value) };
  assert.equal(persistHarnessDraft(storage, snapshot, { "tab-1": ["provider/model"] }), null);
  assert.equal(JSON.parse(values.get(TABS_STORAGE_KEY)).tabs[0].workflowName, "Example");
  assert.deepEqual(JSON.parse(values.get(CLOUD_REVIEW_STORAGE_KEY)), { "tab-1": ["provider/model"] });
});

test("storage quota failures are returned for visible recovery feedback", () => {
  const storage = { setItem: () => { throw new DOMException("Storage full", "QuotaExceededError"); } };
  assert.equal(persistHarnessDraft(storage, snapshot, {}), "Storage full");
});
import { installHarnessDraftPersistence } from "../src/store/harnessPersistenceRuntime.ts";

function makeDraftStore() {
  let state = {
    id: "tab-1",
    workflowName: "Example",
    savedLibraryName: null,
    dirty: false,
    nodes: [{ id: "n1", data: { kind: "shell", status: "idle", config: { command: "echo first" } } }],
    edges: [],
    selectedNodeId: null,
    runStatus: "idle",
    activeRunId: null,
    nodeResults: {},
    currentIteration: 0,
    maxIterations: null,
    runSummary: null,
    activeActivity: null,
    logs: [],
    pendingGate: null,
    activeHarnessTabId: "tab-1",
    harnessTabs: [],
    cloudReviewByTab: {},
    draftPersistenceError: null,
  };
  state.harnessTabs = [state];
  const listeners = new Set();
  const store = {
    getState: () => state,
    setState: (patch) => {
      const previous = state;
      state = { ...state, ...(typeof patch === "function" ? patch(state) : patch) };
      for (const listener of listeners) listener(state, previous);
    },
    subscribe: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  return {
    store,
    get: () => state,
    update: (patch) => store.setState(patch),
  };
}

function makeFakeTimers() {
  let now = 0;
  let nextId = 0;
  const tasks = new Map();
  return {
    setTimeout: (callback, delay = 0) => {
      const id = ++nextId;
      tasks.set(id, { callback, due: now + delay });
      return id;
    },
    clearTimeout: (id) => tasks.delete(id),
    advance: (elapsed) => {
      const target = now + elapsed;
      while (true) {
        const next = [...tasks.entries()].sort((a, b) => a[1].due - b[1].due)[0];
        if (!next || next[1].due > target) break;
        now = next[1].due;
        tasks.delete(next[0]);
        next[1].callback();
      }
      now = target;
    },
    get pending() { return tasks.size; },
  };
}

test("draft listener ignores live events and flushes continuous document edits by the max wait", () => {
  const { store, get, update } = makeDraftStore();
  const timers = makeFakeTimers();
  const values = new Map();
  installHarnessDraftPersistence(store, () => ({ setItem: (key, value) => values.set(key, value) }), timers);

  const signature = (state) => harnessDocumentSignature({
    activeId: state.activeHarnessTabId,
    tabs: [{
      id: state.activeHarnessTabId,
      workflowName: state.workflowName,
      savedLibraryName: state.savedLibraryName,
      dirty: state.dirty,
      nodes: state.nodes,
      edges: state.edges,
    }],
  }, state.cloudReviewByTab);
  const beforeLiveEvent = signature(get());
  update({ logs: [{ text: "live" }], runStatus: "running" });
  assert.equal(signature(get()), beforeLiveEvent);
  assert.equal(timers.pending, 0);
  update({ nodes: [{ id: "n1", data: { kind: "shell", status: "idle", config: { command: "echo second" } } }] });
  timers.advance(300);
  update({ workflowName: "Edited" });
  timers.advance(300);
  update({ dirty: true });
  timers.advance(300);
  update({ nodes: [{ id: "n1", data: { kind: "shell", status: "idle", config: { command: "echo third" } } }] });
  timers.advance(300);
  update({ dirty: false });
  timers.advance(300);
  update({ nodes: [{ id: "n1", data: { kind: "shell", status: "idle", config: { command: "echo fourth" } } }] });
  timers.advance(300);
  update({ nodes: [{ id: "n1", data: { kind: "shell", status: "idle", config: { command: "echo fifth" } } }] });
  timers.advance(199);
  assert.equal(values.size, 0);
  timers.advance(1);
  assert.equal(JSON.parse(values.get(TABS_STORAGE_KEY)).tabs[0].workflowName, "Edited");
  assert.equal(get().draftPersistenceError, null);
});

test("draft listener exposes storage errors and can be unsubscribed", () => {
  const { store, get, update } = makeDraftStore();
  const timers = makeFakeTimers();
  const dispose = installHarnessDraftPersistence(
    store,
    () => ({ setItem: () => { throw new Error("quota exceeded"); } }),
    timers,
  );
  update({ workflowName: "Edited" });
  timers.advance(400);
  assert.equal(get().draftPersistenceError, "quota exceeded");
  dispose();
  assert.equal(timers.pending, 0);
  update({ workflowName: "Edited again" });
  assert.equal(timers.pending, 0);
});
test("closing Studio flushes the latest edit before the debounce expires", () => {
  const { store, update } = makeDraftStore();
  const timers = makeFakeTimers();
  const lifecycle = new EventTarget();
  const values = new Map();
  const dispose = installHarnessDraftPersistence(store, () => ({ setItem: (key, value) => values.set(key, value) }), timers, lifecycle);
  update({ workflowName: "Last edit" });
  lifecycle.dispatchEvent(new Event("pagehide"));
  assert.equal(JSON.parse(values.get(TABS_STORAGE_KEY)).tabs[0].workflowName, "Last edit");
  assert.equal(timers.pending, 0);
  dispose();
});
test("log lines do not make the draft listener read the documents", () => {
  const { store, get, update } = makeDraftStore();
  let reads = 0;
  update({ nodes: [{ id: "n1", data: { kind: "shell", config: { toJSON: () => { reads += 1; return {}; } } } }] });
  const dispose = installHarnessDraftPersistence(store, () => ({ setItem: () => {} }), makeFakeTimers());
  const atStart = reads;
  for (let i = 0; i < 50; i += 1) update({ logs: [...get().logs, { text: `line ${i}` }] });
  assert.equal(reads, atStart);
  update({ workflowName: "Edited" });
  assert.ok(reads > atStart);
  dispose();
});
