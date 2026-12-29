import type { LoorsFlowNode } from "../types/graph";
import { translator, type Locale, type Text } from "../translations/translate.ts";

/** One step held back by a simulation, as the backend journals it. */
export interface SimulatedStep {
  nodeId: string;
  title: string;
  kind: string;
  /** The settings that say what would have happened, with variables filled in. */
  summary: Record<string, unknown>;
  port: string;
}

export interface Simulation {
  calls: SimulatedStep[];
  /** `completed`, `exhausted`, `failed`, `cancelled` or `timeout`. */
  outcome: string;
  summary: string;
  visited: string[];
}

const MODEL_STEPS = new Set(["agent", "llm_judge", "llm_dispatcher"]);

/**
 * Steps that send, write or run something: what a simulation is for. Those the backend holds back
 * (KINDS in engine/effects.rs) except the model and approval ones, plus the sub-workflow,
 * which may contain any of them.
 */
const ACTING_STEPS = new Set([
  "email", "notify", "http_request", "database", "shell", "custom", "kernel", "verifier", "git_checkpoint",
  "create_excel", "excel_rows", "create_csv", "create_word", "create_pdf", "memory_file", "cloud_file", "knowledge_ingest",
  "subgraph",
]);

/** False when it would say nothing useful, or the backend would refuse because a step cannot be held back. */
export function worthSimulating(nodes: Pick<LoorsFlowNode, "data">[]): boolean {
  const refused = nodes.some(({ data }) => data.kind === "swarm" || (data.kind === "knowledge_rag" && data.config.mode === "external"));
  const onlyReads = ({ data }: Pick<LoorsFlowNode, "data">) =>
    (data.kind === "memory_file" && (data.config.mode ?? "read") === "read")
    || (data.kind === "git_checkpoint" && (data.config.mode ?? "diff") === "diff");
  return !refused && nodes.some((node) => ACTING_STEPS.has(node.data.kind) && !onlyReads(node));
}

/** True for steps a model answers: a simulation gives them an empty answer. */
export const isModelStep = (step: SimulatedStep) => MODEL_STEPS.has(step.kind);

/** What the step would have done, as a sentence. */
export function describeStep(step: SimulatedStep, locale: Locale): string {
  const L = translator(locale);
  const value = (key: string) => {
    const raw = step.summary[key];
    return typeof raw === "string" ? raw.trim() : "";
  };
  const path = value("filePath") || value("path");
  const file = (text: Text) => (path ? `${L(text)}: ${path}` : L(text));
  switch (step.kind) {
    case "email": {
      if (value("action") === "fetch") return L("Would read the incoming emails");
      const draft = value("action") === "draft";
      const to = value("to") || L("(no recipient yet)");
      const subject = value("subject");
      return (draft
        ? L("Would save a draft for {to}", { to })
        : L("Would send an email to {to}", { to }))
        + (subject ? L(" with the subject “{subject}”", { subject }) : "");
    }
    case "notify": {
      const channel = value("channel");
      return channel
        ? L("Would send a notice through {channel}", { channel })
        : L("Would send a notice");
    }
    case "http_request":
      return L("Would call") + ` ${value("method") || "GET"} ${value("url") || L("(no address yet)")}`;
    case "database":
      return value("mode") === "write"
        ? L("Would run a query that can change the database")
        : L("Would read from the database");
    case "shell":
    case "custom":
      return L("Would run a command");
    case "kernel":
      return L("Would run Python code");
    case "verifier":
      return L("Would run its checks; here they count as passed");
    case "human_gate":
      return L("Would wait for a person to approve; here it counts as approved");
    case "agent":
      return L("The agent would work here; its answer is left empty");
    case "llm_judge":
      return L("A model would judge the result; here it counts as good");
    case "llm_dispatcher":
      return L("A model would choose the way; here it takes the default one");
    case "create_excel":
      return file("Would create an Excel workbook");
    case "excel_rows":
      return file("Would add or update rows in a workbook");
    case "create_csv":
      return file("Would create a CSV file");
    case "create_word":
      return file("Would create a Word document");
    case "create_pdf":
      return file("Would create a PDF");
    case "memory_file":
      switch (value("mode")) {
        case "append": return file("Would add text to the file");
        case "write": return file("Would overwrite the file");
        default: return file("Would read the file");
      }
    case "cloud_file":
      return value("operation") === "upload"
        ? file("Would upload a file to the cloud")
        : file("Would download a file from the cloud");
    case "git_checkpoint":
      switch (value("mode")) {
        case "snapshot": return L("Would save a snapshot in Git");
        case "rollback": return L("Would discard the uncommitted changes in Git");
        case "delivery_branch": return L("Would create a delivery branch in Git");
        case "delivery_publish": return L("Would commit and push the delivery");
        default: return L("Would read the pending changes in Git");
      }
    case "knowledge_ingest":
      return file("Would add documents to the knowledge index");
    default:
      return L("Would do its work here");
  }
}

/** The long texts of a step (the message, the command, the query), worth reading in full. */
export function stepText(step: SimulatedStep): string {
  return ["message", "messageTemplate", "template", "bodyTemplate", "command", "commandTemplate", "query", "sql", "prompt"]
    .map((key) => step.summary[key])
    .filter((text): text is string => typeof text === "string" && text.trim() !== "")
    .join("\n\n");
}

/** How the simulation ended, as a sentence. */
export function describeOutcome(outcome: string, locale: Locale): string {
  const L = translator(locale);
  switch (outcome) {
    case "completed": return L("The workflow reaches the end.");
    case "exhausted": return L("It stops at a loop that ran out of attempts.");
    case "timeout": return L("It did not finish within two minutes.");
    case "cancelled": return L("It was cancelled.");
    default: return L("It stops with an error.");
  }
}
