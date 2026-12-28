import { type AgentSession, type AgentSessionSummary } from "../../types/graph";
import { tr, type Locale } from "../../translations/translate.ts";

export function loadAgentAuxMap<T>(key: string): Map<string, T> {
  try {
    const raw = localStorage.getItem(key);
    return new Map<string, T>(raw ? JSON.parse(raw) : []);
  } catch { return new Map(); }
}

export function saveAgentAuxMap<T>(key: string, map: Map<string, T>) {
  try { localStorage.setItem(key, JSON.stringify([...map])); } catch { /* Storage unavailable or full. */ }
}

export function makeSessionId(): string {
  return `sess-${crypto.randomUUID()}`;
}

export function normWs(p: string): string {
  const path = p.trim().replace(/\\/g, "/").replace(/^\/\/\?\/UNC\//i, "//").replace(/^\/\/\?\//, "");
  const windows = /^[a-z]:\//i.test(path) || path.startsWith("//");
  const root = path.startsWith("//") ? "//" : path.startsWith("/") ? "/" : "";
  const parts = path.split("/").filter((part) => part && part !== ".");
  const normalized = root + parts.join("/");
  return windows ? normalized.toLowerCase() : normalized;
}

export function summarizeSession(session: AgentSession): AgentSessionSummary {
  const { id, title, workspace, updatedAt, permissionMode, pinned, messages } = session;
  return { id, title, workspace, updatedAt, permissionMode, pinned, messageCount: messages.length };
}

export function displaySessionTitle(title: string, locale: Locale): string {
  const t = title.trim();
  if (t === "Nuevo chat" || t === "New chat") {
    return tr(locale, "New chat");
  }
  if (t === "Nueva sesión" || t === "New session" || !t) {
    return tr(locale, "New session");
  }
  return title;
}

export function formatRelativeAge(epochSecs: number, locale: Locale): string {
  if (!epochSecs) return "";
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - epochSecs);
  if (diff < 60) return tr(locale, "now");
  if (diff < 3600) return `${Math.floor(diff / 60)}m`;
  if (diff < 86400) return `${Math.floor(diff / 3600)}h`;
  return `${Math.floor(diff / 86400)}d`;
}

export function loadStoredProjects(storageKey = "loors_agent_projects"): string[] {
  try {
    const raw = localStorage.getItem(storageKey);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const unique = new Map<string, string>();
    for (const path of parsed) {
      if (typeof path !== "string" || !normWs(path)) continue;
      const key = normWs(path);
      if (!unique.has(key)) unique.set(key, path);
    }
    return [...unique.values()];
  } catch {
    return [];
  }
}

export function saveStoredProjects(list: string[], storageKey = "loors_agent_projects") {
  try {
    localStorage.setItem(storageKey, JSON.stringify(list));
  } catch {
    // ignore
  }
}



/** Mirrors the backend: these are asked every time, so "always allow" would do nothing. */
export const ALWAYS_ASK_TOOLS = new Set([
  "run_isolated_cmd", "docker_exec", "sql_query", "debug_crash", "differential_test",
  "schedule_task", "cancel_scheduled_task", "kill_bg_task", "delete_file", "browser_action",
]);
export function canAlwaysAllow(toolName: string): boolean {
  return !toolName.startsWith("mcp__") && !ALWAYS_ASK_TOOLS.has(toolName);
}
