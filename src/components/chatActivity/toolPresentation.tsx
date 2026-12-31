/** How each tool call is shown: verb, icon and the argument worth reading. */

import { type ReactNode } from "react";
import { Bot, FileCode2, FileText, FolderSearch, GitMerge, Globe, Search, Terminal, Wrench } from "lucide-react";
import { type Locale } from "../../translations/translate.ts";

export interface ActivityToolItem {
  id: string;
  name: string;
  argsJson: string;
  status: string;
  outputPreview?: string;
  durationMs?: number;
  exitCode?: number | null;
  filePath?: string | null;
  diffPreview?: string | null;
  addedLines?: number;
  removedLines?: number;
  screenshotPath?: string | null;
  cursorX?: number | null;
  cursorY?: number | null;
  undone?: boolean;
}

export function isDocumentTool(name: string) {
  return ["create_excel", "create_csv", "create_word", "create_pdf"].includes(name);
}

export interface QueuedMessageItem {
  id: string;
  text: string;
  attachments?: string[];
  /** Handed to the running turn: the agent reads it at its next step. */
  steering?: boolean;
}

export function summarizeToolArgs(argsJson: string): string {
  try {
    const obj = JSON.parse(argsJson) as Record<string, unknown>;
    if (typeof obj.action === "string" && obj.action.trim()) {
      const act = obj.action.trim();
      const target =
        (typeof obj.url === "string" && obj.url.trim()) ||
        (typeof obj.selector === "string" && obj.selector.trim()) ||
        (typeof obj.text === "string" && obj.text.trim()) ||
        "";
      return target ? `${act} · ${target}` : act;
    }
    if (typeof obj.path === "string" && obj.path.trim()) return obj.path;
    if (typeof obj.command === "string" && obj.command.trim()) return obj.command;
    if (typeof obj.url === "string" && obj.url.trim()) return obj.url;
    if (typeof obj.query === "string" && obj.query.trim()) return obj.query;
    if (typeof obj.pattern === "string" && obj.pattern.trim()) return obj.pattern;
    if (typeof obj.symbol === "string" && obj.symbol.trim()) return obj.symbol;
    if (typeof obj.action === "string") {
      return `${obj.action}${typeof obj.selector === "string" ? ` (${obj.selector})` : ""}`;
    }
    // What a worker is called, or its id, or what it has to do.
    for (const key of ["name", "worker", "task"]) {
      if (typeof obj[key] === "string" && obj[key].trim()) return obj[key].trim().slice(0, 80);
    }
    const compact = argsJson.trim();
    return compact === "{}" ? "" : compact.slice(0, 80);
  } catch {
    return argsJson.slice(0, 80);
  }
}

export const TOOL_VERBS: Record<string, { en: [string, string]; es: [string, string] }> = {
  read: { en: ["Reading", "Read"], es: ["Leyendo", "Leído"] },
  edit: { en: ["Editing", "Edited"], es: ["Editando", "Editado"] },
  document: { en: ["Creating document", "Created document"], es: ["Creando documento", "Documento creado"] },
  delete: { en: ["Deleting", "Deleted"], es: ["Eliminando", "Eliminado"] },
  explore: { en: ["Exploring", "Explored"], es: ["Explorando", "Explorado"] },
  search: { en: ["Searching", "Searched"], es: ["Buscando", "Buscado"] },
  run: { en: ["Running", "Ran"], es: ["Ejecutando", "Ejecutado"] },
  web: { en: ["Browsing", "Browsed"], es: ["Navegando", "Navegado"] },
  capabilities: { en: ["Checking capabilities", "Checked capabilities"], es: ["Revisando capacidades", "Capacidades revisadas"] },
  analyze: { en: ["Analyzing", "Analyzed"], es: ["Analizando", "Analizado"] },
  worker: { en: ["Starting worker", "Started worker"], es: ["Lanzando subagente", "Subagente lanzado"] },
  take: { en: ["Taking changes of", "Took changes of"], es: ["Trayendo los cambios de", "Cambios traídos de"] },
};

export function getToolPresentation(
  name: string,
  isRunning: boolean,
  locale: Locale,
): { verb: string; icon: ReactNode } {
  const s = 13;
  const verb = (key: keyof typeof TOOL_VERBS) => TOOL_VERBS[key][locale][isRunning ? 0 : 1];
  switch (name) {
    case "read_file":
    case "read_skill":
      return { verb: verb("read"), icon: <FileText size={s} /> };
    case "edit_file":
    case "write_file":
      return { verb: verb("edit"), icon: <FileCode2 size={s} /> };
    case "create_excel":
    case "create_csv":
    case "create_word":
    case "create_pdf":
      return { verb: verb("document"), icon: <FileText size={s} /> };
    case "delete_file":
      return { verb: verb("delete"), icon: <FileText size={s} /> };
    case "list_files":
    case "find_files":
      return { verb: verb("explore"), icon: <FolderSearch size={s} /> };
    case "grep_search":
    case "code_symbols":
      return { verb: verb("search"), icon: <Search size={s} /> };
    case "run_cmd":
    case "docker_exec":
    case "differential_test":
      return { verb: verb("run"), icon: <Terminal size={s} /> };
    case "web_search":
    case "fetch_url":
    case "browser_action":
      return { verb: verb("web"), icon: <Globe size={s} /> };
    case "list_loors_capabilities":
      return { verb: verb("capabilities"), icon: <Wrench size={s} /> };
    case "binary_inspect":
    case "debug_crash":
      return { verb: verb("analyze"), icon: <Wrench size={s} /> };
    case "start_worker":
      return { verb: verb("worker"), icon: <Bot size={s} /> };
    case "take_worker_changes":
      return { verb: verb("take"), icon: <GitMerge size={s} /> };
    default:
      return { verb: name, icon: <Wrench size={s} /> };
  }
}

export type ToolCategory = "read" | "write" | "search" | "exec" | "web" | "analyze" | "other";

export function toolCategory(name: string): ToolCategory {
  switch (name) {
    case "read_file":
    case "read_skill":
    case "list_files":
    case "find_files":
    case "workspace_tree":
    case "knowledge_tree":
      return "read";
    case "edit_file":
    case "write_file":
    case "delete_file":
    case "apply_patch":
    case "create_excel":
    case "create_csv":
    case "create_word":
    case "create_pdf":
      return "write";
    case "grep_search":
    case "code_symbols":
    case "search_knowledge":
      return "search";
    case "run_cmd":
    case "run_bg_cmd":
    case "docker_exec":
    case "differential_test":
    case "debug_crash":
      return "exec";
    case "web_search":
    case "fetch_url":
    case "browser_action":
      return "web";
    case "binary_inspect":
    case "sql_query":
      return "analyze";
    default:
      return "other";
  }
}

export const CATEGORY_LABELS_ES: Record<ToolCategory, { one: string; many: string }> = {
  read: { one: "lectura", many: "lecturas" },
  write: { one: "edición", many: "ediciones" },
  search: { one: "búsqueda", many: "búsquedas" },
  exec: { one: "comando", many: "comandos" },
  web: { one: "consulta web", many: "consultas web" },
  analyze: { one: "análisis", many: "análisis" },
  other: { one: "acción", many: "acciones" },
};

export const CATEGORY_LABELS_EN: Record<ToolCategory, { one: string; many: string }> = {
  read: { one: "read", many: "reads" },
  write: { one: "edit", many: "edits" },
  search: { one: "search", many: "searches" },
  exec: { one: "command", many: "commands" },
  web: { one: "web lookup", many: "web lookups" },
  analyze: { one: "analysis", many: "analyses" },
  other: { one: "action", many: "actions" },
};

export function formatDuration(ms: number): string {
  if (ms < 1000) return `${Math.round(ms)}ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0)}s`;
  const mins = Math.floor(ms / 60_000);
  const secs = Math.round((ms % 60_000) / 1000);
  return `${mins}m ${String(secs).padStart(2, "0")}s`;
}

export function summarizeToolGroup(
  calls: ActivityToolItem[],
  labels: Record<ToolCategory, { one: string; many: string }>
): string {
  const order: ToolCategory[] = ["read", "search", "write", "exec", "web", "analyze", "other"];
  const counts = new Map<ToolCategory, number>();
  for (const call of calls) {
    const cat = toolCategory(call.name);
    counts.set(cat, (counts.get(cat) ?? 0) + 1);
  }
  const parts: string[] = [];
  for (const cat of order) {
    const n = counts.get(cat);
    if (!n) continue;
    const label = n === 1 ? labels[cat].one : labels[cat].many;
    parts.push(`${n} ${label}`);
  }
  return parts.slice(0, 4).join(" · ");
}
