/** How the agent works on the next message: chat, plan or agent. */

import { useRef, useState } from "react";
import { Bot, ListChecks, MessageSquare } from "lucide-react";
import type { TranslationKey } from "../../../i18n";
import { type Locale, tr } from "../../../translations/translate.ts";

export function useWorkMode({
  locale,
  t,
  pendingAttachments,
  input,
}: {
  locale: Locale;
  t: (key: TranslationKey) => string;
  pendingAttachments: string[];
  input: string;
}) {
  const [workMode, setWorkMode] = useState<"chat" | "plan" | "agent">("agent");
  const [workModeMenuOpen, setWorkModeMenuOpen] = useState(false);
  const workModeMenuRef = useRef<HTMLDivElement>(null);
  const workModeButtonRef = useRef<HTMLButtonElement>(null);
  const workModeLabel = tr(locale, "Work mode");
  const workModes = [
    { id: "chat", label: "Chat", icon: MessageSquare, description: tr(locale, "Chat without tools") },
    { id: "plan", label: "Plan", icon: ListChecks, description: tr(locale, "Inspect and prepare a plan") },
    { id: "agent", label: tr(locale, "Agent"), icon: Bot, description: tr(locale, "Carry out tasks within the current permissions") },
  ] as const;
  const activeWorkMode = workModes.find((mode) => mode.id === workMode) ?? workModes[2];
  const WorkModeIcon = activeWorkMode.icon;
  const composerPlaceholder = workMode === "chat" ? t("agent.composerPlaceholder")
    : workMode === "plan" ? (tr(locale, "What would you like to plan?"))
      : (tr(locale, "Describe the task…"));
  const composerPrompt = () => {
    const body = input.trim();
    if (/^\/(chat|plan|agent|resume|approve)(\s|$)/.test(body)) return body;
    if (!body && pendingAttachments.length === 0) return "";
    return workMode === "agent" ? body : `/${workMode} ${body}`;
  };

  return {
    workMode,
    setWorkMode,
    workModeMenuOpen,
    setWorkModeMenuOpen,
    workModeMenuRef,
    workModeButtonRef,
    workModeLabel,
    workModes,
    activeWorkMode,
    WorkModeIcon,
    composerPlaceholder,
    composerPrompt,
  };
}
