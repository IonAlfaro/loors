/** The way to the backend: the same `invoke` and `listen` over Tauri or over HTTP. */

import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen as tauriListen, type Event, type UnlistenFn } from "@tauri-apps/api/event";
import { readLocale } from "../store/uiPreferences";
import { tr } from "../translations/translate.ts";

const TOKEN_STORAGE_KEY = "loors_headless_token";

export function isTauriDesktop(): boolean {
  return (
    typeof window !== "undefined" &&
    ("__TAURI_INTERNALS__" in window || "__TAURI__" in window)
  );
}

export function getServerToken(): string {
  if (typeof window === "undefined") return "";
  return window.sessionStorage.getItem(TOKEN_STORAGE_KEY) || "";
}

export function setServerToken(token: string) {
  if (typeof window === "undefined") return;
  const trimmed = token.trim();
  if (trimmed) {
    window.sessionStorage.setItem(TOKEN_STORAGE_KEY, trimmed);
  } else {
    window.sessionStorage.removeItem(TOKEN_STORAGE_KEY);
  }
  reconnectSse();
}

export async function checkHeadlessHealth(): Promise<{
  isHeadlessServer: boolean;
  authRequired: boolean;
  authenticated: boolean;
}> {
  if (isTauriDesktop()) {
    return { isHeadlessServer: false, authRequired: false, authenticated: true };
  }
  try {
    const resp = await fetch("/api/health");
    if (!resp.ok) {
      return { isHeadlessServer: false, authRequired: false, authenticated: true };
    }
    const data = await resp.json();
    if (!data?.ok || data?.mode !== "headless") {
      return { isHeadlessServer: false, authRequired: false, authenticated: true };
    }
    const authRequired = Boolean(data.authRequired);
    if (!authRequired) {
      return { isHeadlessServer: true, authRequired: false, authenticated: true };
    }
    const tok = getServerToken();
    if (!tok) {
      return { isHeadlessServer: true, authRequired: true, authenticated: false };
    }
    const vResp = await fetch("/api/auth/verify", {
      method: "POST",
      headers: { Authorization: `Bearer ${tok}` },
    });
    return { isHeadlessServer: true, authRequired: true, authenticated: vResp.ok };
  } catch {
    return { isHeadlessServer: false, authRequired: false, authenticated: true };
  }
}

export function recordDiagnostic(level: "DEBUG" | "INFO" | "WARN" | "ERROR", event: string) {
  if (isTauriDesktop()) {
    void tauriInvoke("record_webview_diagnostic", { level, event }).catch(() => undefined);
  }
}

/** A privacy-safe reason for the log: one line, user folders masked. A long one keeps its beginning and its end, where a program that failed says why. */
export function diagnosticReason(message: string): string {
  const oneLine = message
    .replace(/[A-Za-z]:[\\/]+Users[\\/]+[^\\/\s"']+/gi, "<home>")
    .replace(/\/(?:home|Users)\/[^/\s"']+/g, "<home>")
    .replace(/\s+/g, " ")
    .trim();
  return oneLine.length > 960 ? `${oneLine.slice(0, 160)} … ${oneLine.slice(-800)}` : oneLine;
}

export async function invoke<T>(
  cmd: string,
  args?: Record<string, unknown>
): Promise<T> {
  if (isTauriDesktop()) {
    const started = performance.now();
    try {
      const result = await tauriInvoke<T>(cmd, args);
      recordDiagnostic("DEBUG", `Command ${cmd} completed in ${Math.round(performance.now() - started)} ms`);
      return result;
    } catch (error) {
      // "Browser busy" is the normal answer while the agent drives the browser, not a failure.
      const message = String(error instanceof Error ? error.message : error);
      const busy = message.includes("__BROWSER_BUSY__");
      const reason = busy ? "" : `: ${diagnosticReason(message)}`;
      recordDiagnostic(busy ? "DEBUG" : "ERROR", `Command ${cmd} ${busy ? "was busy" : "rejected"} after ${Math.round(performance.now() - started)} ms${reason}`);
      throw error;
    }
  }

  const headers: Record<string, string> = {
    "Content-Type": "application/json",
  };
  const tok = getServerToken();
  if (tok) {
    headers["Authorization"] = `Bearer ${tok}`;
  }

  const resp = await fetch(`/api/rpc/${encodeURIComponent(cmd)}`, {
    method: "POST",
    headers,
    body: JSON.stringify(args ?? {}),
  });

  if (resp.status === 401) {
    window.dispatchEvent(new CustomEvent("loors:auth-required"));
    throw new Error("Authentication required");
  }

  const json = await resp.json().catch(() => ({ ok: false, error: resp.statusText }));
  if (!resp.ok || !json.ok) {
    // The panel of a server has no access to what only the app on a computer can do.
    if (String(json?.error ?? "").startsWith("Unknown RPC command")) {
      throw new Error(tr(readLocale(), "This is only available in the Loors desktop app."));
    }
    throw new Error(json?.error || `RPC error (${resp.status})`);
  }
  return json.data as T;
}

// Shared SSE connection for all web listeners
type WebListener = (ev: Event<unknown>) => void;
const listenersByEvent = new Map<string, Set<WebListener>>();
let sseSource: AbortController | null = null;
let sseReconnectTimer: number | null = null;
/** The connection dropped: events sent since then are lost. */
let sseInterrupted = false;

function deliverSse(data: string) {
  try {
    const parsed = JSON.parse(data) as { event?: string; payload?: unknown };
    if (!parsed.event) return;
    const set = listenersByEvent.get(parsed.event);
    if (!set) return;
    for (const cb of set) {
      try { cb({ event: parsed.event, id: 0, payload: parsed.payload }); } catch { /* listener error */ }
    }
  } catch { /* malformed event */ }
}

function ensureSseConnected() {
  if (typeof window === "undefined" || isTauriDesktop() || sseSource || sseReconnectTimer !== null || !listenersByEvent.size) return;
  const controller = new AbortController();
  sseSource = controller;
  void (async () => {
    let retry = true;
    try {
      const tok = getServerToken();
      const headers: Record<string, string> = { Accept: "text/event-stream" };
      if (tok) headers.Authorization = `Bearer ${tok}`;
      const response = await fetch("/api/events", { headers, signal: controller.signal, cache: "no-store", redirect: "error" });
      if (response.status === 401) {
        retry = false;
        window.dispatchEvent(new CustomEvent("loors:auth-required"));
        return;
      }
      // 403: the token is valid but its role has no live events (e.g. operator). Not a login problem.
      if (response.status === 403) {
        retry = false;
        return;
      }
      if (!response.ok || !response.body || !response.headers.get("content-type")?.startsWith("text/event-stream")) throw new Error("Invalid event stream");
      const reader = response.body.getReader();
      const decoder = new TextDecoder();
      let pending = "";
      // The server sends "missed" too, when it had to skip some for a slow client.
      deliverSse(JSON.stringify({ event: sseInterrupted ? "loors://events-missed" : "loors://events-connected" }));
      sseInterrupted = false;
      try {
        while (!controller.signal.aborted) {
          const { value, done } = await reader.read();
          if (done) break;
          pending += decoder.decode(value, { stream: true });
          if (pending.length > 8 * 1024 * 1024) throw new Error("Event stream buffer exceeded");
          let end: number;
          while ((end = pending.indexOf("\n\n")) >= 0) {
            const frame = pending.slice(0, end);
            pending = pending.slice(end + 2);
            const data = frame.split("\n").filter(line => line.startsWith("data:")).map(line => line.slice(5).trimStart()).join("\n");
            if (data && !controller.signal.aborted) deliverSse(data);
          }
        }
      } finally { await reader.cancel().catch(() => {}); reader.releaseLock(); }
    } catch { /* reconnect below */ }
    finally {
      if (sseSource === controller) {
        sseSource = null;
        if (retry && !controller.signal.aborted && listenersByEvent.size) {
          sseInterrupted = true;
          sseReconnectTimer = window.setTimeout(() => { sseReconnectTimer = null; ensureSseConnected(); }, 2500);
        }
      }
    }
  })();
}

function reconnectSse() {
  if (sseReconnectTimer !== null) { window.clearTimeout(sseReconnectTimer); sseReconnectTimer = null; }
  sseSource?.abort();
  sseSource = null;
  ensureSseConnected();
}

export async function listen<T>(
  event: string,
  handler: (event: Event<T>) => void
): Promise<UnlistenFn> {
  if (isTauriDesktop()) {
    return tauriListen<T>(event, handler);
  }

  let set = listenersByEvent.get(event);
  if (!set) {
    set = new Set();
    listenersByEvent.set(event, set);
  }
  const wrapped = handler as WebListener;
  set.add(wrapped);
  ensureSseConnected();

  return () => {
    const cur = listenersByEvent.get(event);
    if (cur) {
      cur.delete(wrapped);
      if (cur.size === 0) listenersByEvent.delete(event);
    }
    if (listenersByEvent.size === 0) {
      if (sseReconnectTimer !== null) { window.clearTimeout(sseReconnectTimer); sseReconnectTimer = null; }
      sseSource?.abort();
      sseSource = null;
    }
  };
}

/** For best-effort calls whose failure is survivable: keeps the UI quiet but leaves a trace in the diagnostics log. */
export function ignoreFailure(context: string): (error: unknown) => void {
  return (error) => recordDiagnostic("WARN", `${context}: ${error instanceof Error ? error.message : String(error)}`);
}
