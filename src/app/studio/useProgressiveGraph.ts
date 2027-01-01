/** Mount large canvases in batches while keeping the complete graph in the workflow store. */

import { useEffect, useMemo, useState } from "react";
import type { LoorsFlowEdge, LoorsFlowNode } from "../../types/graph";

const LARGE_GRAPH_SIZE = 60;
const NODES_PER_FRAME = 20;

export function useProgressiveGraph(
  tabId: string,
  nodes: LoorsFlowNode[],
  edges: LoorsFlowEdge[],
  visible: boolean,
) {
  const [progress, setProgress] = useState({ tabId: "", count: NODES_PER_FRAME });
  const large = nodes.length >= LARGE_GRAPH_SIZE;
  const count = large ? (progress.tabId === tabId ? progress.count : NODES_PER_FRAME) : nodes.length;
  const rendering = count < nodes.length;

  useEffect(() => {
    if (!visible) return;
    if (!rendering) {
      if (progress.tabId !== tabId) setProgress({ tabId, count: Infinity });
      return;
    }
    const frame = window.requestAnimationFrame(() => {
      const next = count + NODES_PER_FRAME;
      setProgress({ tabId, count: next < nodes.length ? next : Infinity });
    });
    return () => window.cancelAnimationFrame(frame);
  }, [tabId, count, nodes.length, progress.tabId, rendering, visible]);

  return useMemo(() => {
    if (!rendering) return { nodes, edges, rendering };
    const shown = nodes.slice(0, count);
    const ids = new Set(shown.map((node) => node.id));
    return { nodes: shown, edges: edges.filter(({ source, target }) => ids.has(source) && ids.has(target)), rendering };
  }, [count, edges, nodes, rendering]);
}
