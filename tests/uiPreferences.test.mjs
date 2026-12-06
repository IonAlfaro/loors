import assert from "node:assert/strict";
import test from "node:test";
import { createUiPreferencesSlice } from "../src/store/uiPreferencesSlice.ts";
import {
  panelStorageKey,
  readActiveModelPath,
  readAppMode,
  readAutoSaveHarnesses,
  readLocale,
  readPanelOpen,
  writePreference,
} from "../src/store/uiPreferences.ts";

function memoryStorage(initial = {}) {
  const values = new Map(Object.entries(initial));
  return {
    values,
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, String(value)),
  };
}

test("interface preferences load independently and preserve existing defaults", () => {
  const storage = memoryStorage({
    loors_app_mode: "harness",
    loors_locale: "es",
    loors_auto_save_harnesses: "0",
    loors_active_model_path: "cloud::openai::model",
  });
  assert.equal(readAppMode(storage), "harness");
  assert.equal(readLocale(storage), "es");
  assert.equal(readAutoSaveHarnesses(storage), false);
  assert.equal(readActiveModelPath(storage), "cloud::openai::model");
  assert.equal(readPanelOpen(storage, "agent", "left"), true);
  assert.equal(readPanelOpen(storage, "agent", "right"), false);
  assert.equal(panelStorageKey("harness", "right"), "loors_harness_right_open");
});

test("unavailable preference storage falls back and reports failed writes", () => {
  const storage = {
    getItem: () => { throw new Error("blocked"); },
    setItem: () => { throw new Error("blocked"); },
  };
  assert.equal(readAppMode(storage), "agent");
  assert.equal(readLocale(storage), "en");
  assert.equal(readAutoSaveHarnesses(storage), true);
  assert.equal(writePreference(storage, "loors_locale", "es"), false);
});

test("preference slice owns defaults and applies interface actions", () => {
  let state = {};
  const set = (patch) => {
    state = { ...state, ...(typeof patch === "function" ? patch(state) : patch) };
  };
  const get = () => state;
  const slice = createUiPreferencesSlice(set, get, {});
  state = { ...state, ...slice };
  assert.equal(state.appMode, "agent");
  assert.equal(state.locale, "en");
  assert.equal(state.autoSaveHarnesses, true);

  state.setAppMode("harness");
  state.setLocale("es");
  state.setRightPanelOpen(false);
  state.setAutoSaveHarnesses(false);
  assert.equal(state.appMode, "harness");
  assert.equal(state.locale, "es");
  assert.equal(state.rightPanelOpen, false);
  assert.equal(state.autoSaveHarnesses, false);
});
