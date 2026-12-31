/** The custom nodes, and which one is being edited. */

import type { StateCreator } from "zustand";
import type { GraphStoreState } from "./useGraphStore";

type CustomNodeActions = Pick<GraphStoreState, "customNodes" | "tuningModalModelPath" | "editingCustomNode" | "setCustomNodes" | "openTuningModal" | "setEditingCustomNode">;

export const createCustomNodesSlice: StateCreator<GraphStoreState, [], [], CustomNodeActions> = (set) => ({
  customNodes: [],
  tuningModalModelPath: null,
  editingCustomNode: null,
  setCustomNodes: (customNodes) => set({ customNodes }),
  openTuningModal: (tuningModalModelPath) => set({ tuningModalModelPath }),
  setEditingCustomNode: (editingCustomNode) => set({ editingCustomNode }),
});