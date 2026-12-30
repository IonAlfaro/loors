/** The nodes and connections as the canvas draws them: colours, focus and loops. */

import { useMemo } from "react";
import { MarkerType } from "@xyflow/react";
import { useGraphStore } from "../../store/useGraphStore";
import { type Locale, tr } from "../../translations/translate.ts";
import { isResourceKind, type LoorsFlowEdge, type LoorsFlowNode } from "../../types/graph";

/** Workflows keep the colour their connections were created with: draw it with the current palette. */
const EDGE_STROKES: Record<string, string> = {
  "#a855f7": "var(--node-model)",
  "#22c55e": "var(--node-yes)",
  "#4ade80": "var(--node-yes)",
  "#ef4444": "var(--node-no)",
  "#2dd4bf": "var(--node-skill)",
  "#fb923c": "var(--node-mcp)",
  "#0ea5e9": "var(--node-technical)",
  "#06b6d4": "var(--node-read)",
};

const edgeStroke = (stroke: string | undefined) => (stroke ? EDGE_STROKES[stroke.toLowerCase()] ?? stroke : undefined);

export function useDisplayGraph({
  locale,
  rightPanelTab,
  dimResourceEdges,
  selectedNodeId,
  nodes,
  edges,
  rightPanelCollapsed,
  canvasFar,
  inspectorEdgeId,
}: {
  locale: Locale;
  rightPanelTab: "inspector" | "architect";
  dimResourceEdges: boolean;
  selectedNodeId: string | null;
  nodes: LoorsFlowNode[];
  edges: LoorsFlowEdge[];
  rightPanelCollapsed: boolean;
  canvasFar: boolean;
  inspectorEdgeId: string | null;
}) {
  const showEdgeLabels = !canvasFar;
  // Selecting a node keeps it and the nodes wired to it at full strength and
  // fades everything else, so its neighbourhood reads at a glance.
  const focusIds = useMemo(() => {
    if (!selectedNodeId || !nodes.some((node) => node.id === selectedNodeId)) return null;
    const ids = new Set([selectedNodeId]);
    for (const edge of edges) {
      if (edge.source === selectedNodeId) ids.add(edge.target);
      else if (edge.target === selectedNodeId) ids.add(edge.source);
    }
    return ids;
  }, [nodes, edges, selectedNodeId]);
  const displayNodes = useMemo(() => {
    if (!focusIds) return nodes;
    return nodes.map((node) => focusIds.has(node.id)
      ? node
      : { ...node, className: [node.className, "is-faded"].filter(Boolean).join(" ") });
  }, [nodes, focusIds]);
  const nodeResults = useGraphStore((s) => s.nodeResults);
  const displayEdges = useMemo(() => {
    const kindById = new Map(nodes.map((node) => [node.id, node.data.kind]));
    const nodeById = new Map(nodes.map((node) => [node.id, node]));
    let loopbacks = 0;
    return edges.map((edge) => {
      const sourceKind = kindById.get(edge.source);
      const resource = Boolean(edge.sourceHandle?.endsWith("_ref")
        || (sourceKind && isResourceKind(sourceKind) && edge.sourceHandle !== "exec"));
      const connected = edge.source === selectedNodeId || edge.target === selectedNodeId;
      const highlighted = connected && edge.id === inspectorEdgeId && rightPanelTab === "inspector" && !rightPanelCollapsed;
      const source = nodeById.get(edge.source);
      const target = nodeById.get(edge.target);
      const loopback = !resource && source && target && target.position.x <= source.position.x;
      // Below every node between both ends; each further loop gets its own lane.
      const laneY = loopback
        ? Math.max(...nodes
          .filter((node) => node.position.x >= target.position.x - 240 && node.position.x <= source.position.x + 240)
          .map((node) => node.position.y + (node.measured?.height ?? 160))) + 28 + 16 * loopbacks++
        : 0;
      const taken = !resource && nodeResults[edge.source]?.out_port === (edge.sourceHandle ?? "exec");
      const stroke = highlighted ? "var(--accent-fg)"
        : taken ? "var(--success)"
        : edgeStroke(edge.style?.stroke) ?? (resource ? "var(--muted)" : "var(--text)");
      const retryLabel = edge.sourceHandle === "retry" && (!edge.label || edge.label === "loop retry");
      return {
        ...edge,
        ...(loopback ? { type: "loopback", data: { ...edge.data, laneY } } : {}),
        markerEnd: (taken ? undefined : edge.markerEnd) ?? (resource ? undefined : {
          type: MarkerType.ArrowClosed, color: stroke, width: 15, height: 15,
        }),
        label: retryLabel
          ? (connected || showEdgeLabels ? (tr(locale, "Retry")) : undefined)
          : edge.label,
        className: connected
          ? [edge.className, "is-connected-to-selection"].filter(Boolean).join(" ")
          : edge.className,
        style: {
          ...edge.style,
          stroke,
          strokeDasharray: edge.style?.strokeDasharray ?? (resource ? "5 4" : loopback && !taken ? "7 5" : undefined),
          opacity: connected ? 1 : focusIds ? 0.15 : dimResourceEdges && resource ? 0.35 : loopback && !taken ? 0.6 : edge.style?.opacity ?? 1,
          strokeWidth: highlighted ? 4 : connected || taken ? 3 : loopback ? 1.6 : edge.style?.strokeWidth ?? (resource ? 1.4 : 2.4),
        },
      };
    });
  }, [edges, nodes, focusIds, dimResourceEdges, selectedNodeId, showEdgeLabels, locale, inspectorEdgeId, rightPanelTab, rightPanelCollapsed, nodeResults]);

  return { displayNodes, showEdgeLabels, displayEdges };
}
