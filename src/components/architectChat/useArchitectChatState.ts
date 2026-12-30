/** State of the Workflow Designer's conversation: messages, queue, attachments and proposals. */

import { useCloseOnOutsideClick } from "../../lib/useCloseOnOutsideClick";
import { NODE_BLUEPRINTS, startingConfig, type LoorsNodeKind, type ReasoningEffort } from "../../types/graph";
import { useEffect, useRef, useState } from "react";
import { invoke } from "../../lib/bridge";
import { useGraphStore } from "../../store/useGraphStore";
import { getNodeDescription, getNodeGuide, getNodeLabel, useI18n } from "../../i18n";
import { parseGraphPatch, parseWorkflowJson, workflowRevision, type LoorsGraphPatch, type LoorsWorkflowFile } from "../../types/graph";
import { type ActivityToolItem, type QueuedMessageItem } from "../ChatActivity";
import { tr, translator } from "../../translations/translate.ts";
import { useArchitectModels } from "./useArchitectModels";
import { useArchitectStream } from "./useArchitectStream";
import { useArchitectAttachments } from "./useArchitectAttachments";
import { useProposals } from "./useProposals";

export interface ChatMsg {
  id: string;
  tabId: string;
  role: "user" | "assistant";
  content: string;
  attachments?: string[];
  thinking?: string;
  toolCalls?: ActivityToolItem[];
  workflow?: LoorsWorkflowFile | null;
  patch?: LoorsGraphPatch | null;
  rawActionJson?: string | null;
  baseRevision?: string;
  applied?: {
    revision: string;
    workflow: LoorsWorkflowFile;
    libraryName: string | null;
    dirty: boolean;
  };
}

export type ArchitectStreamEvent =
  | { type: "token"; is_thinking: boolean; token: string }
  | { type: "tool_started"; id: string; name: string; args_json: string }
  | {
      type: "tool_finished";
      id: string;
      name: string;
      output_preview: string;
      duration_ms: number;
      status: string;
    };

export interface ArchitectSkillInfo {
  name: string;
  path: string;
  source: string;
}

export interface ArchitectChatProps {
  open: boolean;
  onApplyGraph: (
    wf: LoorsWorkflowFile,
    opts: { isPatch: boolean; summary?: string; restore?: { libraryName: string | null; dirty: boolean } }
  ) => void;
}

export function getAttachTag(pathOrName: string): { tag: string; cls: string } {
  const lower = pathOrName.toLowerCase();
  if (lower.endsWith(".pdf")) return { tag: "PDF", cls: "att-pdf" };
  if (lower.endsWith(".docx") || lower.endsWith(".odt")) return { tag: "DOC", cls: "att-doc" };
  if (lower.endsWith(".xlsx") || lower.endsWith(".csv")) return { tag: "XLS", cls: "att-xls" };
  if (/\.(png|jpe?g|webp|gif|bmp)$/i.test(lower)) return { tag: "IMG", cls: "att-img" };
  const base = pathOrName.split(/[\\/]/).pop() ?? pathOrName;
  if (!base.includes(".")) return { tag: "DIR", cls: "att-doc" };
  const ext = base.split(".").pop();
  return {
    tag: ext && ext.length <= 5 ? ext.toUpperCase() : "FILE",
    cls: "att-file",
  };
}

export function extractGraphActionFromReply(text: string): {
  workflow: LoorsWorkflowFile | null;
  patch: LoorsGraphPatch | null;
  rawActionJson: string | null;
  displayText: string;
} {
  const regex = /```(?:json)?\s*([\s\S]*?)```/gi;
  let match: RegExpExecArray | null;
  while ((match = regex.exec(text)) !== null) {
    const raw = match[1].trim();
    const patch = parseGraphPatch(raw);
    if (patch) {
      const displayText = (
        text.slice(0, match.index) + text.slice(match.index + match[0].length)
      ).trim();
      return { workflow: null, patch, rawActionJson: raw, displayText };
    }
    try {
      const workflow = parseWorkflowJson(raw);
      const displayText = (
        text.slice(0, match.index) + text.slice(match.index + match[0].length)
      ).trim();
      return { workflow, patch: null, rawActionJson: raw, displayText };
    } catch {
      // try next block
    }
  }
  const firstBrace = text.indexOf("{");
  const lastBrace = text.lastIndexOf("}");
  if (firstBrace !== -1 && lastBrace > firstBrace) {
    const raw = text.slice(firstBrace, lastBrace + 1);
    const patch = parseGraphPatch(raw);
    if (patch) {
      const displayText = (text.slice(0, firstBrace) + text.slice(lastBrace + 1)).trim();
      return { workflow: null, patch, rawActionJson: raw, displayText };
    }
    try {
      const workflow = parseWorkflowJson(raw);
      const displayText = (text.slice(0, firstBrace) + text.slice(lastBrace + 1)).trim();
      return { workflow, patch: null, rawActionJson: raw, displayText };
    } catch {
      return { workflow: null, patch: null, rawActionJson: null, displayText: text };
    }
  }
  return { workflow: null, patch: null, rawActionJson: null, displayText: text };
}

export function useArchitectChatState({ open, onApplyGraph }: ArchitectChatProps) {
  const { locale, t } = useI18n();
  const nodes = useGraphStore((s) => s.nodes);
  const activeTabId = useGraphStore((s) => s.activeHarnessTabId);
  const selectedBackend = useGraphStore((s) => s.selectedBackend);
  const exportWorkflow = useGraphStore((s) => s.exportWorkflow);
  const architectSeedPrompt = useGraphStore((s) => s.architectSeedPrompt);
  const setArchitectSeedPrompt = useGraphStore((s) => s.setArchitectSeedPrompt);
  const architectSeedAutoSend = useGraphStore((s) => s.architectSeedAutoSend);
  const sendPromptRef = useRef<((text: string) => Promise<void>) | null>(null);
  const modelLoadProgress = useGraphStore((s) => s.modelLoadProgress);
  const globalActiveModelPath = useGraphStore((s) => s.activeModelPath);
  const setGlobalActiveModelPath = useGraphStore((s) => s.setActiveModelPath);

  const [history, setMessages] = useState<ChatMsg[]>([]);
  const messages = history.filter((m) => m.tabId === activeTabId);
  const [input, setInput] = useState("");
  const [sending, setSending] = useState(false);
  const sendingTabId = useRef<string | null>(null);
  const [queue, setQueue] = useState<(QueuedMessageItem & { tabId: string })[]>([]);
  const nextQueued = queue.find((item) => item.tabId === activeTabId);
  const [error, setError] = useState<string | null>(null);
  const [isDraggingOver, setIsDraggingOver] = useState(false);
  const [expandedThinking, setExpandedThinking] = useState<Record<string, boolean>>({});
  const [expandedTools, setExpandedTools] = useState<Record<string, boolean>>({});
  const [modelMenuOpen, setModelMenuOpen] = useState(false);
  const modelMenuRef = useRef<HTMLDivElement>(null);
  const [reasoningEffort, setReasoningEffort] = useState<ReasoningEffort>(() => {
    try {
      const saved = localStorage.getItem("loors_architect_effort");
      if (saved && ["off", "minimal", "low", "medium", "high", "xhigh", "max"].includes(saved)) {
        return saved as ReasoningEffort;
      }
    } catch {
      // ignore
    }
    return "medium";
  });

  const listRef = useRef<HTMLDivElement>(null);
  const stickToBottomRef = useRef(true);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const messagesRef = useRef<ChatMsg[]>(messages);
  messagesRef.current = messages;
  const manualStopRef = useRef(false);

  useCloseOnOutsideClick(modelMenuOpen, modelMenuRef, setModelMenuOpen, "close");

  const {
    graphWorkspace,
    activeModelPath,
    graphContextSize,
    localModels,
    cloudProviders,
    setOverrideModel,
    skillInfo,
  } = useArchitectModels({ open, nodes, globalActiveModelPath });

  const {
    setPendingAttachments,
    pendingAttachments,
    stagingFiles,
    stageExternalFiles,
    handlePickFiles,
    handlePickFolder,
  } = useArchitectAttachments({ locale, setError, graphWorkspace });

  // A tab whose workflow was replaced by a different one (New, open, import) starts a fresh
  // conversation: the old messages, queue and "Apply" buttons describe a graph that is gone.
  const architectEpochs = useGraphStore((s) => s.architectEpochByTab);
  const seenEpochs = useRef<Record<string, number>>({});
  useEffect(() => {
    const stale = Object.keys(architectEpochs).filter(
      (tabId) => (seenEpochs.current[tabId] ?? 0) !== architectEpochs[tabId]
    );
    seenEpochs.current = { ...architectEpochs };
    if (stale.length === 0) return;
    setMessages((prev) => prev.filter((m) => !stale.includes(m.tabId)));
    setQueue((prev) => prev.filter((item) => !stale.includes(item.tabId)));
    if (stale.includes(activeTabId)) {
      setError(null);
      setPendingAttachments([]);
    }
  }, [architectEpochs, activeTabId, setPendingAttachments]);

  useEffect(() => {
    if (!open || !architectSeedPrompt) return;
    const seed = architectSeedPrompt;
    setArchitectSeedPrompt(null);
    if (architectSeedAutoSend && sendPromptRef.current) {
      void sendPromptRef.current(seed);
      return;
    }
    setInput(seed);
    setTimeout(() => inputRef.current?.focus(), 40);
  }, [open, architectSeedPrompt, architectSeedAutoSend, setArchitectSeedPrompt]);

  const {
    streamContent,
    streamThinking,
    streamTools,
    streamThinkingRef,
    streamToolsRef,
    setStreamThinking,
    setStreamContent,
    setStreamTools,
  } = useArchitectStream();

  useEffect(() => {
    const el = listRef.current;
    if (el && stickToBottomRef.current) {
      el.scrollTop = el.scrollHeight;
    }
  }, [messages.length, streamContent, streamThinking, streamTools.length]);

  const sendPrompt = async (promptText: string, explicitAttachments?: string[]) => {
    const tabId = activeTabId;
    const trimmed = promptText.trim();
    const attachmentsToSend = explicitAttachments ?? pendingAttachments;
    if (!trimmed && attachmentsToSend.length === 0) return;

    if (sending) {
      setQueue((prev) => [
        ...prev,
        {
          id: `q-${Date.now()}-${Math.random().toString(36).slice(2, 5)}`,
          tabId,
          text: trimmed,
          attachments: attachmentsToSend.length > 0 ? [...attachmentsToSend] : undefined,
        },
      ]);
      setInput("");
      if (!explicitAttachments) setPendingAttachments([]);
      return;
    }

    manualStopRef.current = false;
    setError(null);
    const userMsg: ChatMsg = {
      id: `u-${Date.now()}`,
      tabId,
      role: "user",
      content: trimmed,
      attachments: attachmentsToSend.length > 0 ? [...attachmentsToSend] : undefined,
    };
    const nextHistory = [...messagesRef.current, userMsg];
    setMessages((prev) => [...prev, userMsg]);
    stickToBottomRef.current = true;
    setInput("");
    if (!explicitAttachments) setPendingAttachments([]);
    sendingTabId.current = tabId;
    setSending(true);
    streamThinkingRef.current = "";
    streamToolsRef.current = [];
    setStreamThinking("");
    setStreamContent("");
    setStreamTools([]);

    try {
      const currentGraph = exportWorkflow();
      const baseRevision = workflowRevision(currentGraph);
      const currentGraphJson = JSON.stringify(currentGraph, null, 2);
      const reply = await invoke<string>("architect_chat", {
        backend: selectedBackend,
        modelPath: activeModelPath,
        contextSize: graphContextSize,
        reasoningEffort,
        messages: nextHistory.map((m) => ({
          role: m.role,
          content: m.content,
          attachments: m.attachments ?? [],
        })),
        currentGraphJson,
      });

      const {
        workflow: parsedWf,
        patch: parsedPatch,
        rawActionJson,
        displayText,
      } = extractGraphActionFromReply(reply);
      setMessages((prev) => [
        ...prev,
        {
          id: `a-${Date.now()}`,
          tabId,
          baseRevision,
          role: "assistant",
          content: parsedWf || parsedPatch ? displayText : reply,
          thinking: streamThinkingRef.current || undefined,
          toolCalls: streamToolsRef.current.length > 0 ? [...streamToolsRef.current] : undefined,
          workflow: parsedWf,
          patch: parsedPatch,
          rawActionJson,
        },
      ]);
    } catch (err) {
      const msg = typeof err === "string" ? err : String(err);
      if (manualStopRef.current || msg.includes("detenida")) {
        if (streamThinkingRef.current || streamToolsRef.current.length > 0) {
          setMessages((prev) => [
            ...prev,
            {
              id: `a-${Date.now()}`,
              tabId,
              role: "assistant",
              content: tr(locale, "Generation stopped by the user."),
              thinking: streamThinkingRef.current || undefined,
              toolCalls:
                streamToolsRef.current.length > 0 ? [...streamToolsRef.current] : undefined,
            },
          ]);
        }
      } else {
        setError(msg);
      }
    } finally {
      setSending(false);
      streamThinkingRef.current = "";
      streamToolsRef.current = [];
      setStreamThinking("");
      setStreamContent("");
      setStreamTools([]);
    }
  };

  useEffect(() => {
    if (!sending && !manualStopRef.current && nextQueued) {
      setQueue((prev) => prev.filter((item) => item.id !== nextQueued.id));
      void sendPrompt(nextQueued.text, nextQueued.attachments ?? []);
    }
  // eslint-disable-next-line react-hooks/exhaustive-deps -- sends the next queued prompt once per change of queue head or sending state, not on every render
  }, [sending, nextQueued]);

  const { applyProposal } = useProposals({ onApplyGraph, locale, exportWorkflow, setMessages, setError });

  const handleStop = async () => {
    manualStopRef.current = true;
    try {
      await invoke("stop_architect_chat");
    } catch {
      // ignore
    }
  };

  const buildNodeExplainPrompt = (kind: LoorsNodeKind) => {
    const bp = NODE_BLUEPRINTS[kind];
    const label = getNodeLabel(kind, locale);
    const ports = (list: typeof bp.inputs) =>
      list.length > 0 ? list.map((p) => `${p.id} (${p.kind})`).join(", ") : "—";
    const reference = [
      `kind: ${kind}`,
      `${tr(locale, "description")}: ${getNodeDescription(kind, locale)}`,
      `${tr(locale, "guide")}: ${getNodeGuide(kind, locale) || "—"}`,
      `inputs: ${ports(bp.inputs)}`,
      `outputs: ${ports(bp.outputs)}`,
      `defaultConfig: ${JSON.stringify(startingConfig(kind, locale))}`,
    ].join("\n");
    return tr(locale, "Explain the \"{label}\" node: what it is, what it's for, how to configure it, how its ports connect, and a short example of using it in a workflow. Don't modify the graph.\n\nNode reference:\n{reference}", { label, reference });
  };

  sendPromptRef.current = (text: string) => sendPrompt(text);
  const L = translator(locale);

  const streamThinkOpen = expandedThinking["__stream__"] ?? false;
  return {
    locale,
    t,
    nodes,
    activeTabId,
    modelLoadProgress,
    setGlobalActiveModelPath,
    setMessages,
    messages,
    input,
    setInput,
    sending,
    sendingTabId,
    streamThinking,
    streamContent,
    streamTools,
    queue,
    setQueue,
    nextQueued,
    pendingAttachments,
    setPendingAttachments,
    stagingFiles,
    isDraggingOver,
    setIsDraggingOver,
    expandedThinking,
    setExpandedThinking,
    expandedTools,
    setExpandedTools,
    localModels,
    cloudProviders,
    setOverrideModel,
    modelMenuOpen,
    setModelMenuOpen,
    modelMenuRef,
    reasoningEffort,
    setReasoningEffort,
    skillInfo,
    error,
    listRef,
    stickToBottomRef,
    inputRef,
    activeModelPath,
    stageExternalFiles,
    handlePickFiles,
    handlePickFolder,
    sendPrompt,
    applyProposal,
    handleStop,
    buildNodeExplainPrompt,
    L,
    streamThinkOpen,
  };
}

export type ArchitectChatState = ReturnType<typeof useArchitectChatState>;
