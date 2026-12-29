import { Shield } from "lucide-react";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";
import { tr, type Locale } from "../../translations/translate.ts";

export type ChatStateKind = "waiting" | "running" | "failed" | "unread";
const PROBLEMS = ["error", "blocked", "incomplete", "step_limit"];
const ORDER: ChatStateKind[] = ["waiting", "running", "failed", "unread"];

/** What a chat of the sidebar wants to say, or null when there is nothing new in it. */
export function chatState(ctx: Pick<AgentWorkspaceCtx, "permissions" | "questions" | "runningSessionIds" | "unreadChats" | "turnOutcomes">, id: string): ChatStateKind | null {
  if (ctx.permissions[id] || ctx.questions[id]) return "waiting";
  if (ctx.runningSessionIds.includes(id)) return "running";
  const unread = ctx.unreadChats[id];
  if (!unread) return null;
  const outcome = ctx.turnOutcomes[id]?.status;
  if (outcome === "needs_input") return "waiting";
  return PROBLEMS.includes(outcome ?? "") ? "failed" : unread;
}

/** The one that matters most among several chats, for a project that is folded. */
export function topChatState(states: (ChatStateKind | null)[]): ChatStateKind | null {
  return ORDER.find((kind) => states.includes(kind)) ?? null;
}

export function ChatState({ kind, locale }: { kind: ChatStateKind; locale: Locale }) {
  const label = {
    waiting: tr(locale, "Waiting for you"),
    running: tr(locale, "Working"),
    failed: tr(locale, "Ended with a problem"),
    unread: tr(locale, "Finished, not read yet"),
  }[kind];
  return (
    <span className={`chat-state is-${kind}`} role="img" aria-label={label} title={label}>
      {kind === "waiting" ? <Shield size={12} /> : <span className="chat-state-dot" />}
    </span>
  );
}
