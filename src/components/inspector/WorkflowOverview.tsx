/** What the inspector shows with no node selected: the workflow and what is left to set up. */

import { Check, ChevronRight, Cpu, FileText, FolderOpen, Play, Plus, ShieldAlert } from "lucide-react";
import { getNodeTitle } from "../../i18n";
import { getHarnessReadiness } from "../../lib/harnessReadiness";
import { WorkspaceField } from "./helpers";
import type { InspectorState } from "./useInspectorState";

export function WorkflowOverview({ state, onStartHarness, onShowConsole }: {
  state: InspectorState;
  onStartHarness: () => void;
  onShowConsole: () => void;
}) {
  const {
    locale,
    workflowName,
    runStatus,
    L,
    nodes,
    edges,
    updateNodeConfig,
    taskNode,
    modelNode,
    jumpToNode,
    renderModelSelect,
  } = state;
  if (!nodes.length) {
    return (
      <div className="loors-inspector harness-overview">
        <div className="harness-overview-head">
          <h2>{L("Start a workflow")}</h2>
          <p>{L("Give an agent a task you can run again.")}</p>
        </div>
        <div className="harness-overview-flow">
          <span>{L("Task")}</span><ChevronRight size={12} />
          <span>{L("Agent")}</span><ChevronRight size={12} />
          <span>{L("Output")}</span>
        </div>
        <button type="button" className="btn-primary harness-overview-action" onClick={onStartHarness}>
          <Plus size={14} /> {L("Create a starter workflow")}
        </button>
      </div>
    );
  }

  const readiness = getHarnessReadiness(nodes, edges, locale);
  const { hasProject, hasTask, hasTrigger, modelIssueNode, otherIssue } = readiness;
  const otherIssueNode = nodes.find((item) => item.id === otherIssue?.nodeId);
  const project = String(taskNode?.data.config.workspace ?? "").trim();
  const running = runStatus === "running";
  const hasRun = runStatus !== "idle";
  const setupField = (done: boolean, icon: React.ReactNode, title: string, help: string, content: React.ReactNode) => (
    <section className="workflow-setup-field">
      <div className="workflow-setup-heading">
        <span className="workflow-setup-icon" aria-hidden="true">{icon}</span>
        <div>
          <h3>{title}</h3>
          <p>{help}</p>
        </div>
        {done && <span className="workflow-setup-complete" title={L("Configured")} aria-label={L("Configured")}><Check size={14} /></span>}
      </div>
      <div className="workflow-setup-control">{content}</div>
    </section>
  );

  return (
    <div className="loors-inspector harness-overview workflow-setup">
      <div className="harness-overview-head workflow-setup-header">
        <div className="harness-overview-title">
          <h2 title={workflowName}>{workflowName}</h2>
          {(running || readiness.ready) && (
            <span className="harness-overview-status" data-state={running ? "running" : "ready"}>
              {running ? L("Running") : L("Ready to run")}
            </span>
          )}
        </div>
        <p>{L("Configure the essentials for this workflow.")}</p>
      </div>

      <div className="workflow-setup-fields">
        {taskNode && !hasTrigger && setupField(
          hasTask, <FileText size={17} />, L("Task"),
          L("Describe what the agent should accomplish."),
          <label className="field">
            <span className="sr-only">{L("What should the agent do?")}</span>
            <textarea rows={4} placeholder={L("Fix the failing tests and make sure the build passes")}
              value={String(taskNode.data.config.prompt ?? "")}
              onChange={(e) => updateNodeConfig(taskNode.id, { prompt: e.target.value })} />
          </label>,
        )}
        {taskNode && setupField(
          hasProject, <FolderOpen size={17} />, L("Project folder"),
          L("The folder the agent can work in."),
          <WorkspaceField label={L("Project folder")} showPickLabel value={project === "." ? "" : project}
            placeholder={L("Folder the agent works in")}
            onChange={(val) => updateNodeConfig(taskNode.id, { workspace: val })} />,
        )}
        {(modelNode || modelIssueNode) && setupField(
          !modelIssueNode, <Cpu size={17} />, L("Model"),
          L("Choose the model used by the agent."),
          modelIssueNode && modelIssueNode.data.kind !== "local_model" ? (
            <button type="button" className="btn-secondary" onClick={() => jumpToNode(modelIssueNode)}>
              {L("Connect a model to “{title}”", { title: getNodeTitle(modelIssueNode.data, locale) })}
              <ChevronRight size={14} />
            </button>
          ) : modelNode ? renderModelSelect(modelNode, L("Model")) : null,
        )}
      </div>

      {otherIssue && (
        <div className="setup-issue" role="status">
          <ShieldAlert size={16} aria-hidden="true" />
          <span>{otherIssue.message}</span>
          {otherIssueNode && (
            <button type="button" className="harness-overview-link" onClick={() => jumpToNode(otherIssueNode)}>
              {L("Review")} <ChevronRight size={14} />
            </button>
          )}
        </div>
      )}

      {running && (
        <button type="button" className="btn-secondary harness-overview-action" onClick={onShowConsole}>
          <Play size={14} /> {L("Open console")}
        </button>
      )}
      {hasRun && !running && (
        <button type="button" className="harness-overview-link" onClick={onShowConsole}>
          {L("View last run")}
        </button>
      )}
      <button type="button" className="harness-overview-link" onClick={onStartHarness}>
        <Plus size={14} /> {L("New workflow")}
      </button>
    </div>
  );
}
