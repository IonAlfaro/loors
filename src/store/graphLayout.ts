/** Where the nodes go when they are arranged, and how each kind of connection looks. */

import type { Connection } from "@xyflow/react";
import type { LoorsFlowEdge, LoorsFlowNode } from "../types/graph.ts";

/** Steps in columns, by their distance from the start; resources in a column of their own. */
export function arrangeNodes(nodes: LoorsFlowNode[], edges: LoorsFlowEdge[]): LoorsFlowNode[] {
  const resourceKinds = new Set([
    "local_model",
    "skill",
    "mcp_server",
    "workspace",
    "knowledge_rag",
  ]);
  const execNodes = nodes.filter((n) => !resourceKinds.has(n.data.kind));
  const resNodes = nodes.filter((n) => resourceKinds.has(n.data.kind));

  // BFS column assignment from task_input along non-retry edges
  const colMap = new Map<string, number>();
  const start =
    execNodes.find((n) => n.data.kind === "trigger") ??
    execNodes.find((n) => n.data.kind === "task_input") ??
    execNodes[0];
  if (start) {
    const queue: string[] = [start.id];
    colMap.set(start.id, 0);
    while (queue.length > 0) {
      const curr = queue.shift()!;
      const currCol = colMap.get(curr) ?? 0;
      for (const e of edges) {
        if (e.source === curr && e.sourceHandle !== "retry" && !colMap.has(e.target)) {
          if (!resourceKinds.has(nodes.find((n) => n.id === e.target)?.data.kind ?? "")) {
            colMap.set(e.target, currCol + 1);
            queue.push(e.target);
          }
        }
      }
    }
  }

  const colCounts = new Map<number, number>();
  return nodes.map((n) => {
    if (resourceKinds.has(n.data.kind)) {
      const idx = resNodes.findIndex((r) => r.id === n.id);
      return { ...n, position: { x: 40, y: 360 + idx * 170 } };
    }
    const col = colMap.get(n.id) ?? 1;
    const row = colCounts.get(col) ?? 0;
    colCounts.set(col, row + 1);
    return {
      ...n,
      position: { x: 40 + col * 290, y: 120 + row * 210 },
    };
  });
}

/** The edge of a new connection, with the colour of what it carries. */
export function edgeFor(connection: Connection): LoorsFlowEdge {
  const isRetry =
    connection.sourceHandle === "retry" || connection.targetHandle === "feedback";
  const isModel =
    connection.sourceHandle === "model_ref" || connection.targetHandle === "model_ref";
  const isSkill =
    connection.sourceHandle === "skill_ref" || connection.targetHandle === "skill_ref";
  const isMcp =
    connection.sourceHandle === "mcp_ref" || connection.targetHandle === "mcp_ref";
  const isWorkspace =
    connection.sourceHandle === "workspace_ref" || connection.targetHandle === "workspace_ref";
  const isKnowledge =
    connection.sourceHandle === "knowledge_ref" || connection.targetHandle === "knowledge_ref";

  return {
    ...connection,
    id: `e-${connection.source}-${connection.sourceHandle ?? "out"}-${connection.target}-${connection.targetHandle ?? "in"}-${Date.now()}`,
    animated: isRetry,
    style: isRetry
      ? { stroke: "#22c55e", strokeWidth: 2 }
      : isModel
        ? { stroke: "#a855f7", strokeDasharray: "5 4" }
        : isSkill
          ? { stroke: "#2dd4bf", strokeDasharray: "5 4" }
          : isMcp
            ? { stroke: "#fb923c", strokeDasharray: "5 4" }
            : isWorkspace
              ? { stroke: "#0ea5e9", strokeDasharray: "5 4" }
              : isKnowledge
                ? { stroke: "#06b6d4", strokeDasharray: "5 4" }
                : undefined,
  };
}
