import type { LoorsFlowEdge, LoorsFlowNode } from "../types/graph";

export interface GraphDocumentSnapshot {
  nodes: LoorsFlowNode[];
  edges: LoorsFlowEdge[];
}

interface History {
  undo: GraphDocumentSnapshot[];
  redo: GraphDocumentSnapshot[];
  dragStart?: GraphDocumentSnapshot;
}

export class GraphDocumentHistory {
  private readonly histories = new Map<string, History>();

  private forTab(tabId: string): History {
    let history = this.histories.get(tabId);
    if (!history) {
      history = { undo: [], redo: [] };
      this.histories.set(tabId, history);
    }
    return history;
  }

  record(tabId: string, snapshot: GraphDocumentSnapshot, before?: GraphDocumentSnapshot): void {
    const history = this.forTab(tabId);
    history.undo.push(before ?? snapshot);
    if (history.undo.length > 100) history.undo.shift();
    history.redo = [];
  }

  isDragging(tabId: string): boolean {
    return this.histories.get(tabId)?.dragStart !== undefined;
  }

  beginDrag(tabId: string, snapshot: GraphDocumentSnapshot): void {
    const history = this.forTab(tabId);
    history.dragStart ??= snapshot;
  }

  takeDragStart(tabId: string): GraphDocumentSnapshot | undefined {
    const history = this.histories.get(tabId);
    if (!history?.dragStart) return undefined;
    const snapshot = history.dragStart;
    delete history.dragStart;
    return snapshot;
  }

  restore(
    tabId: string,
    direction: "undo" | "redo",
    current: GraphDocumentSnapshot,
  ): GraphDocumentSnapshot | undefined {
    const history = this.forTab(tabId);
    if (history.dragStart) return undefined;
    const snapshot = history[direction].pop();
    if (!snapshot) return undefined;
    history[direction === "undo" ? "redo" : "undo"].push(current);
    return snapshot;
  }

  delete(tabId: string): void {
    this.histories.delete(tabId);
  }
}
