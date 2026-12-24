import type { LoorsFlowNode } from "../types/graph";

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
export function describeStep(step: SimulatedStep, spanish: boolean): string {
  const L = (en: string, es: string) => (spanish ? es : en);
  const value = (key: string) => {
    const raw = step.summary[key];
    return typeof raw === "string" ? raw.trim() : "";
  };
  const path = value("filePath") || value("path");
  const file = (en: string, es: string) => (path ? L(`${en}: ${path}`, `${es}: ${path}`) : L(en, es));
  switch (step.kind) {
    case "email": {
      if (value("action") === "fetch") return L("Would read the incoming emails", "Leería los correos recibidos");
      const draft = value("action") === "draft";
      const to = value("to") || L("(no recipient yet)", "(sin destinatario todavía)");
      const subject = value("subject");
      return (draft
        ? L(`Would save a draft for ${to}`, `Guardaría un borrador para ${to}`)
        : L(`Would send an email to ${to}`, `Enviaría un correo a ${to}`))
        + (subject ? L(` with the subject “${subject}”`, ` con el asunto «${subject}»`) : "");
    }
    case "notify": {
      const channel = value("channel");
      return channel
        ? L(`Would send a notice through ${channel}`, `Enviaría un aviso por ${channel}`)
        : L("Would send a notice", "Enviaría un aviso");
    }
    case "http_request":
      return L("Would call", "Llamaría a") + ` ${value("method") || "GET"} ${value("url") || L("(no address yet)", "(sin dirección todavía)")}`;
    case "database":
      return value("mode") === "write"
        ? L("Would run a query that can change the database", "Lanzaría una consulta que puede modificar la base de datos")
        : L("Would read from the database", "Leería de la base de datos");
    case "shell":
    case "custom":
      return L("Would run a command", "Ejecutaría un comando");
    case "kernel":
      return L("Would run Python code", "Ejecutaría código Python");
    case "verifier":
      return L("Would run its checks; here they count as passed", "Pasaría sus comprobaciones; aquí se dan por buenas");
    case "human_gate":
      return L("Would wait for a person to approve; here it counts as approved", "Esperaría a que alguien lo apruebe; aquí se da por aprobado");
    case "agent":
      return L("The agent would work here; its answer is left empty", "Aquí trabajaría el agente; su respuesta queda vacía");
    case "llm_judge":
      return L("A model would judge the result; here it counts as good", "Un modelo valoraría el resultado; aquí se da por bueno");
    case "llm_dispatcher":
      return L("A model would choose the way; here it takes the default one", "Un modelo elegiría el camino; aquí se toma el de por defecto");
    case "create_excel":
      return file("Would create an Excel workbook", "Crearía un Excel");
    case "excel_rows":
      return file("Would add or update rows in a workbook", "Añadiría o actualizaría filas en un Excel");
    case "create_csv":
      return file("Would create a CSV file", "Crearía un CSV");
    case "create_word":
      return file("Would create a Word document", "Crearía un documento de Word");
    case "create_pdf":
      return file("Would create a PDF", "Crearía un PDF");
    case "memory_file":
      switch (value("mode")) {
        case "append": return file("Would add text to the file", "Añadiría texto al archivo");
        case "write": return file("Would overwrite the file", "Sobrescribiría el archivo");
        default: return file("Would read the file", "Leería el archivo");
      }
    case "cloud_file":
      return value("operation") === "upload"
        ? file("Would upload a file to the cloud", "Subiría un archivo a la nube")
        : file("Would download a file from the cloud", "Descargaría un archivo de la nube");
    case "git_checkpoint":
      switch (value("mode")) {
        case "snapshot": return L("Would save a snapshot in Git", "Guardaría una instantánea en Git");
        case "rollback": return L("Would discard the uncommitted changes in Git", "Descartaría los cambios sin confirmar en Git");
        case "delivery_branch": return L("Would create a delivery branch in Git", "Crearía una rama de entrega en Git");
        case "delivery_publish": return L("Would commit and push the delivery", "Haría commit y push de la entrega");
        default: return L("Would read the pending changes in Git", "Leería los cambios pendientes en Git");
      }
    case "knowledge_ingest":
      return file("Would add documents to the knowledge index", "Añadiría documentos al índice de conocimiento");
    default:
      return L("Would do its work here", "Haría su trabajo aquí");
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
export function describeOutcome(outcome: string, spanish: boolean): string {
  const L = (en: string, es: string) => (spanish ? es : en);
  switch (outcome) {
    case "completed": return L("The workflow reaches the end.", "El flujo llega hasta el final.");
    case "exhausted": return L("It stops at a loop that ran out of attempts.", "Se detiene en un bucle que agotó sus intentos.");
    case "timeout": return L("It did not finish within two minutes.", "No terminó en dos minutos.");
    case "cancelled": return L("It was cancelled.", "Se canceló.");
    default: return L("It stops with an error.", "Se detiene con un error.");
  }
}
