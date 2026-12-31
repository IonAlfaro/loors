import type { Locale } from "../translations/translate.ts";
import {
  validateGraphBeforeRun,
  type GraphValidationIssue,
  type LoorsFlowEdge,
  type LoorsFlowNode,
} from "../types/graph";

export interface HarnessReadiness {
  taskNode?: LoorsFlowNode;
  modelNode?: LoorsFlowNode;
  /** Model node without a model, or an agent/judge with no model connected. */
  modelIssueNode?: LoorsFlowNode;
  hasProject: boolean;
  hasTask: boolean;
  /** A trigger starts it, so there is no task to write. */
  hasTrigger: boolean;
  issues: GraphValidationIssue[];
  /** First problem outside the project / task / model checklist. */
  otherIssue?: GraphValidationIssue;
  /** Number of setup steps still open (checklist steps + other issues). */
  missing: number;
  ready: boolean;
}

/** What still has to be set up before a harness can run. */
export function getHarnessReadiness(
  nodes: LoorsFlowNode[],
  edges: LoorsFlowEdge[],
  locale: Locale = "en",
): HarnessReadiness {
  const issues = validateGraphBeforeRun(nodes, edges, locale);
  const taskNode = nodes.find((item) => item.data.kind === "task_input");
  const modelNode = nodes.find((item) => item.data.kind === "local_model");
  const project = String(taskNode?.data.config.workspace ?? "").trim();
  const hasProject = !taskNode || Boolean(project && project !== ".");
  // With a trigger, the message that starts each run is the task.
  const hasTrigger = nodes.some((item) => item.data.kind === "trigger");
  const hasTask = !taskNode || hasTrigger || Boolean(String(taskNode.data.config.prompt ?? "").trim());
  const modelIssueNode = nodes.find((item) => issues.some((problem) => problem.nodeId === item.id) &&
    (item.data.kind === "local_model" || ((item.data.kind === "agent" || item.data.kind === "llm_judge" || item.data.kind === "llm_dispatcher"
      || (item.data.kind === "custom" && item.data.config.runner === "prompt"))
      && !edges.some((edge) => edge.target === item.id && edge.targetHandle === "model_ref"))));
  const otherIssues = issues.filter((problem) => {
    const projectIssue = problem.nodeId === taskNode?.id && problem.field === "workspace";
    const modelIssue = problem.nodeId === modelIssueNode?.id &&
      (problem.field === "modelPath" || problem.port?.id === "model_ref");
    return !projectIssue && !modelIssue;
  });
  const missing = Number(!hasProject) + Number(!hasTask) + Number(Boolean(modelIssueNode)) + otherIssues.length;
  return {
    taskNode,
    modelNode,
    modelIssueNode,
    hasProject,
    hasTask,
    hasTrigger,
    issues,
    otherIssue: otherIssues[0],
    missing,
    ready: missing === 0,
  };
}
