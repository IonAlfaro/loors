/** What the inspector shows with no node selected: the workflow and what is left to set up. */

import { Check, ChevronRight, Play, Plus, ShieldAlert } from "lucide-react";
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
  const { hasProject, hasTask, modelIssueNode, otherIssue } = readiness;
  const otherIssueNode = nodes.find((item) => item.id === otherIssue?.nodeId);
  const project = String(taskNode?.data.config.workspace ?? "").trim();
  const running = runStatus === "running";
  const hasRun = runStatus !== "idle";
  const steps = [
    ...(taskNode ? [hasProject, hasTask] : []),
    ...(modelNode || modelIssueNode ? [!modelIssueNode] : []),
  ];
  const doneCount = steps.filter(Boolean).length;
  const stepMark = (done: boolean, index: number) => (
    <span className={`setup-step-mark ${done ? "is-done" : ""}`} aria-hidden="true">
      {done ? <Check size={12} strokeWidth={2.6} /> : index}
    </span>
  );
  let stepIndex = 0;

  return (
    <div className="loors-inspector harness-overview">
      <div className="harness-overview-head">
        <div className="harness-overview-title">
          <h2 title={workflowName}>{workflowName}</h2>
          <span className="harness-overview-status" data-state={running ? "running" : readiness.ready ? "ready" : "blocked"}>
            {running ? L("Running") : readiness.ready ? L("Ready to run") : L("Setup needed")}
          </span>
        </div>
        {steps.length > 0 && (
          <div className="setup-progress" aria-label={L("{doneCount} of {count} steps done", { doneCount, count: steps.length })}>
            <div className="setup-progress-track">
              <span style={{ width: `${(doneCount / steps.length) * 100}%` }} />
            </div>
            <small>{L("{doneCount} of {count} ready", { doneCount, count: steps.length })}</small>
          </div>
        )}
      </div>

      <ol className="setup-checklist">
        {taskNode && (
          <li className={`setup-step ${hasProject ? "is-done" : ""}`}>
            {stepMark(hasProject, ++stepIndex)}
            <div className="setup-step-body">
              <WorkspaceField
                label={L("Project folder")}
                value={project === "." ? "" : project}
                placeholder={L("Folder the agent works in")}
                onChange={(val) => updateNodeConfig(taskNode.id, { workspace: val })}
              />
            </div>
          </li>
        )}
        {taskNode && (
          <li className={`setup-step ${hasTask ? "is-done" : ""}`}>
            {stepMark(hasTask, ++stepIndex)}
            <div className="setup-step-body">
              <label className="field">
                <span>{L("What should the agent do?")}</span>
                <textarea
                  rows={4}
                  placeholder={L("Fix the failing tests and make sure the build passes")}
                  value={String(taskNode.data.config.prompt ?? "")}
                  onChange={(e) => updateNodeConfig(taskNode.id, { prompt: e.target.value })}
                />
              </label>
            </div>
          </li>
        )}
        {(modelNode || modelIssueNode) && (
          <li className={`setup-step ${modelIssueNode ? "" : "is-done"}`}>
            {stepMark(!modelIssueNode, ++stepIndex)}
            <div className="setup-step-body">
              <div className="field">
                <span>{L("Model")}</span>
                {modelIssueNode && modelIssueNode.data.kind !== "local_model" ? (
                  <button type="button" className="btn-secondary" onClick={() => jumpToNode(modelIssueNode)}>
                    {L("Connect a model to “{title}”", { title: getNodeTitle(modelIssueNode.data, locale) })}
                    <ChevronRight size={14} />
                  </button>
                ) : modelNode ? (
                  <div className="u-row-6">{renderModelSelect(modelNode, L("Model"))}</div>
                ) : null}
              </div>
            </div>
          </li>
        )}
      </ol>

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
