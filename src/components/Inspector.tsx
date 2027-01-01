/** The right panel for the selected node: its header, settings and last result. */

import {
  ArrowDownLeft,
  ArrowLeft,
} from "lucide-react";
import { getNodeDescription, getNodeGuide } from "../i18n";

import { WorkflowOverview } from "./inspector/WorkflowOverview";
import { useInspectorState } from "./inspector/useInspectorState";
import { buildNodeView, type InspectorCtx } from "./inspector/nodeView";
import { NODE_SECTIONS } from "./inspector/nodeSections";
import { CONNECTED_ACCOUNTS_ENABLED } from "../lib/experimentalFeatures";
import { AccountOptions } from "./inspector/AccountOptions";
import { NodeHeader } from "./inspector/NodeHeader";
import { ModelLink } from "./inspector/ModelLink";
import { LastExecution } from "./inspector/LastExecution";

export function Inspector({ onStartHarness, onShowConsole, onHighlightEdge }: {
  onStartHarness: () => void;
  onShowConsole: () => void;
  onHighlightEdge: (edgeId: string | null) => void;
}) {
  const state = useInspectorState({ onStartHarness, onShowConsole, onHighlightEdge });
  const { locale, L, node, jumpToNode, executionResult, navigation, setNavigation, setSelectedNodeId } = state;
  if (!node) return <WorkflowOverview state={state} onStartHarness={onStartHarness} onShowConsole={onShowConsole} />;

  const view = buildNodeView(state, node);
  const ctx: InspectorCtx = { ...state, ...view, node };
  const { requiresModel, previousNode, displayTitle, renderPorts, flowInputs, configuredResources, availableResources, consumers, outputs, hasBranches, branches } = view;
  const Section = NODE_SECTIONS[node.data.kind];
  return (
    <div className="loors-inspector">
      <NodeHeader ctx={ctx} />

      <div className="inspector-body">
        <button type="button" className="harness-overview-link" onClick={() => setSelectedNodeId(null)}>
          <ArrowDownLeft size={14} /> {L("Workflow overview")}
        </button>
        {previousNode && (
          <button type="button" className="harness-overview-link" onClick={() => {
            setNavigation({ current: previousNode.id, previous: navigation?.previous.slice(0, -1) ?? [] });
            jumpToNode(previousNode);
          }}>
            <ArrowLeft size={14} /> {L("Back to")} {displayTitle(previousNode)}
          </button>
        )}
        {requiresModel && (
          <ModelLink ctx={ctx} />
        )}
        {renderPorts(L("Resources"), "input", configuredResources)}
        {availableResources.length > 0 && (
          <details key={`available-resources-${node.id}`} className="inspector-disclosure">
            <summary>{L("Available resource ports")}</summary>
            {renderPorts(L("Resources"), "input", availableResources)}
          </details>
        )}

        {Section && <Section ctx={ctx} />}
        {CONNECTED_ACCOUNTS_ENABLED && <AccountOptions />}
        {renderPorts(L("Used by"), "output", consumers)}
        {hasBranches && node.data.kind !== "llm_judge" && node.data.kind !== "llm_dispatcher" && node.data.kind !== "condition" && branches}
        {renderPorts(L("Inputs"), "input", flowInputs)}
        {!hasBranches && renderPorts(L("Outputs"), "output", outputs)}
        {executionResult && (
          <LastExecution key={`execution-${node.id}`} ctx={ctx} executionResult={executionResult} />
        )}
        <details key={node.id} className="inspector-disclosure">
          <summary>{L("Node guide")}</summary>
          <p>{getNodeDescription(node.data.kind, locale)}</p>
          <p>{getNodeGuide(node.data.kind, locale)}</p>
        </details>

      </div>
    </div>
  );
}
