/** The name of the selected node and what can be done with it. */

import { Copy, MoreHorizontal, Play, Star, Trash2 } from "lucide-react";
import { isResourceKind } from "../../types/graph";
import { NodeIcon } from "../nodes/LoorsNode";
import type { InspectorCtx } from "./nodeView";
import { TestStepButton } from "./TestStepButton";

export function NodeHeader({ ctx }: { ctx: InspectorCtx }) {
  const {
    blueprint,
    node,
    L,
    nodeTitle,
    updateNodeTitle,
    typeLabel,
    runStatus,
    canConvertCustom,
    handleConvertToCustom,
    duplicateNode,
    deleteNode,
  } = ctx;
  return (
    <div className="inspector-head">
      <div className="inspector-identity">
        <span className="inspector-node-icon" style={{ color: blueprint.accent }}><NodeIcon kind={node.data.kind} /></span>
        <div>
          <input className="inspector-name" type="text" aria-label={L("Node name")}
            value={nodeTitle} onChange={(event) => updateNodeTitle(node.id, event.target.value)} />
          <span>{typeLabel}</span>
        </div>
      </div>
      <div className="inspector-head-actions">
        {!isResourceKind(node.data.kind) && (
          <button type="button" className="btn-secondary"
            title={L("Reuses previous outputs")}
            disabled={runStatus === "running"}
            onClick={() => window.dispatchEvent(new CustomEvent("loors:run-workflow", {
              detail: { startNodeId: node.id },
            }))}>
            <Play size={14} /> {L("Run from here")}
          </button>
        )}
        <TestStepButton key={`test-${node.id}`} nodeId={node.id} kind={node.data.kind} />
        <details key={node.id} className="inspector-node-actions">
          <summary className="icon-btn" title={L("Node actions")} aria-label={L("Node actions")}>
            <MoreHorizontal size={16} />
          </summary>
          <div className="inspector-node-menu" onClick={(event) => {
            if (event.target instanceof Element && event.target.closest("button")) {
              event.currentTarget.closest("details")?.removeAttribute("open");
            }
          }}>
            {canConvertCustom && (
              <button type="button" onClick={handleConvertToCustom}>
                <Star size={14} /> {L("Save as reusable node")}
              </button>
            )}
            <button type="button" onClick={() => duplicateNode(node.id)}>
              <Copy size={14} /> {L("Duplicate")}
            </button>
            <button type="button" className="danger" onClick={() => deleteNode(node.id)}>
              <Trash2 size={14} /> {L("Delete node")}
            </button>
          </div>
        </details>
      </div>
    </div>
  );
}
