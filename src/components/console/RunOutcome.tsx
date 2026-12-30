/** What the last run left: the step that failed, changes to review and documents. */

import { useState } from "react";
import { CircleAlert, FileSpreadsheet, FileText } from "lucide-react";
import { getNodeTitle } from "../../i18n";
import { invoke } from "../../lib/bridge";
import type { GraphStoreState } from "../../store/useGraphStore";
import type { Locale } from "../../translations/translate";
import type { Translate } from "../../translations/translate.ts";
import type { LoorsFlowEdge, LoorsFlowNode } from "../../types/graph";

export function RunOutcome({
  onFocusNode,
  locale,
  L,
  nodes,
  edges,
  runStatus,
  nodeResults,
  runSummary,
  getActiveWorkspace,
  openDiffTab,
}: {
  onFocusNode: (id: string) => void;
  locale: Locale;
  L: Translate;
  nodes: LoorsFlowNode[];
  edges: LoorsFlowEdge[];
  runStatus: GraphStoreState["runStatus"];
  nodeResults: GraphStoreState["nodeResults"];
  runSummary: string | null;
  getActiveWorkspace: () => string;
  openDiffTab: () => void;
}) {

  const [openError, setOpenError] = useState<{ runId: string; path: string } | null>(null);
  const failedNode = runStatus === "failed"
    ? nodes.find((node) => node.data.status === "error")
    : undefined;
  const canReviewChanges = runStatus === "completed" &&
    nodes.some((node) => node.data.kind === "human_gate" && node.data.status === "success");
  const documents = runStatus === "completed" ? nodes.flatMap((node) => {
    const format = node.data.kind === "create_excel" ? "Excel"
      : node.data.kind === "create_pdf" ? "PDF" : null;
    const result = nodeResults[node.id];
    if (!format || node.data.config.intermediateDocument === true ||
      result?.status !== "success" || result.value_truncated || !result.value_preview) return [];
    const workspaceEdge = edges.find((edge) => edge.target === node.id && edge.targetHandle === "workspace_ref");
    const workspaceNode = nodes.find((candidate) => candidate.id === workspaceEdge?.source && candidate.data.kind === "workspace");
    const workspace = String(workspaceNode?.data.config.path ?? "").trim()
      || String(node.data.config.workspace ?? "").trim()
      || getActiveWorkspace();
    return [{ id: node.id, runId: result.run_id, format, path: result.value_preview, workspace }];
  }) : [];
  return (
    <>
      {(failedNode || canReviewChanges || documents.length > 0) && (
        <div className="console-outcome">
          {failedNode && (
            <div className="console-outcome-row">
              <CircleAlert size={18} className="console-outcome-error" aria-hidden="true" />
              <div className="console-outcome-copy">
                <strong>{getNodeTitle(failedNode.data, locale)}</strong>
                <span>{runSummary || L("Step failed")}</span>
              </div>
              <button type="button" className="console-outcome-action" onClick={() => onFocusNode(failedNode.id)}>
                {L("View step")}
              </button>
            </div>
          )}
          {canReviewChanges && (
            <button type="button" className="console-outcome-action" onClick={openDiffTab}>
              {L("Review changes")}
            </button>
          )}
          {documents.map(({ id, runId, format, path, workspace }) => {
            const Icon = format === "Excel" ? FileSpreadsheet : FileText;
            const filename = path.split(/[\\/]/).pop() || path;
            return (
              <div key={id} className="console-outcome-row">
                <Icon size={18} aria-hidden="true" />
                <div className="console-outcome-copy">
                  <strong title={path}>{filename}</strong>
                  <span>{format}</span>
                </div>
                <button
                  type="button"
                  className="console-outcome-action"
                  aria-label={`${L("Open")} ${filename}`}
                  onClick={async () => {
                    setOpenError(null);
                    try {
                      await invoke("open_workflow_document", { workspace, relPath: path });
                    } catch {
                      setOpenError({ runId, path });
                      onFocusNode(id);
                    }
                  }}
                >
                  {L("Open")}
                </button>
              </div>
            );
          })}
          {documents.some(({ runId, path }) => runId === openError?.runId && path === openError.path) && (
            <span role="alert">{L("Could not open the file. See its path in the inspector.")}</span>
          )}
        </div>
      )}
    </>
  );
}
