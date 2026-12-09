import { isLocalProjector, NODE_BLUEPRINTS, type LoorsNodeKind, type ReasoningEffort } from "../../types/graph";
import { useEffect, useRef, useState } from "react";
import { invoke } from "../../lib/bridge";
import { listen } from "../../lib/bridge";
import { useGraphStore } from "../../store/useGraphStore";
import { getNodeDescription, getNodeGuide, getNodeLabel, useI18n } from "../../i18n";
import { applyGraphPatch, parseGraphPatch, parseWorkflowJson, summarizeGraphPatch, workflowRevision, type CloudProviderConfig, type LocalModelFile, type LoorsGraphPatch, type LoorsWorkflowFile } from "../../types/graph";
import { type ActivityToolItem, type QueuedMessageItem } from "../ChatActivity";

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
  const [streamThinking, setStreamThinking] = useState("");
  const [streamContent, setStreamContent] = useState("");
  const [streamTools, setStreamTools] = useState<ActivityToolItem[]>([]);
  const [queue, setQueue] = useState<(QueuedMessageItem & { tabId: string })[]>([]);
  const nextQueued = queue.find((item) => item.tabId === activeTabId);
  const [pendingAttachments, setPendingAttachments] = useState<string[]>([]);
  const [stagingFiles, setStagingFiles] = useState(false);
  const [isDraggingOver, setIsDraggingOver] = useState(false);
  const [expandedThinking, setExpandedThinking] = useState<Record<string, boolean>>({});
  const [expandedTools, setExpandedTools] = useState<Record<string, boolean>>({});
  const [localModels, setLocalModels] = useState<LocalModelFile[]>([]);
  const [cloudProviders, setCloudProviders] = useState<CloudProviderConfig[]>([]);
  const [overrideModel, setOverrideModel] = useState("");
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
  const [skillInfo, setSkillInfo] = useState<ArchitectSkillInfo | null>(null);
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
  }, [architectEpochs, activeTabId]);
  const [error, setError] = useState<string | null>(null);

  const listRef = useRef<HTMLDivElement>(null);
  const stickToBottomRef = useRef(true);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const messagesRef = useRef<ChatMsg[]>(messages);
  messagesRef.current = messages;
  const streamThinkingRef = useRef("");
  const streamToolsRef = useRef<ActivityToolItem[]>([]);
  const manualStopRef = useRef(false);

  const graphModelNode = nodes.find((n) => n.data.kind === "local_model");
  const graphTaskNode = nodes.find((n) => n.data.kind === "task_input");
  const graphWorkspace = String(graphTaskNode?.data.config.workspace ?? ".");
  const rawGraphModelPath = String(graphModelNode?.data.config.modelPath ?? "").trim();
  const graphModelPath =
    rawGraphModelPath === "models/qwen2.5-coder-7b-instruct-q4_k_m.gguf"
      ? ""
      : rawGraphModelPath;
  const graphContextSize = Number(graphModelNode?.data.config.contextSize ?? 0);
  const firstCloudModel = (() => {
    const p = cloudProviders.find((cp) => cp.enabled && cp.models.length > 0);
    return p ? `cloud::${p.id}::${p.models[0]}` : "";
  })();
  const activeModelPath =
    overrideModel ||
    globalActiveModelPath ||
    graphModelPath ||
    localModels[0]?.path ||
    firstCloudModel ||
    "";

  useEffect(() => {
    if (!modelMenuOpen) return;
    const onDown = (e: MouseEvent) => {
      if (modelMenuRef.current && !modelMenuRef.current.contains(e.target as Node)) {
        setModelMenuOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setModelMenuOpen(false);
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [modelMenuOpen]);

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

  useEffect(() => {
    if (!open) return;
    const refresh = () => {
      invoke<LocalModelFile[]>("scan_local_models")
        .then((list) => setLocalModels(list.filter((m) => !isLocalProjector(m))))
        .catch(() => {});
      invoke<CloudProviderConfig[]>("get_cloud_providers")
        .then(setCloudProviders)
        .catch(() => setCloudProviders([]));
    };
    refresh();
    invoke<ArchitectSkillInfo>("get_architect_skill_info", {
      workspace: graphWorkspace,
    })
      .then(setSkillInfo)
      .catch(() => {});
    window.addEventListener("loors:models-changed", refresh);
    window.addEventListener("loors:providers-changed", refresh);
    return () => {
      window.removeEventListener("loors:models-changed", refresh);
      window.removeEventListener("loors:providers-changed", refresh);
    };
  }, [open, graphWorkspace]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    listen<ArchitectStreamEvent>("loors://architect-event", (ev) => {
      if (cancelled) return;
      const p = ev.payload;
      if (p.type === "token") {
        if (p.is_thinking) {
          streamThinkingRef.current += p.token;
          setStreamThinking(streamThinkingRef.current);
        } else {
          setStreamContent((prev) => prev + p.token);
        }
      } else if (p.type === "tool_started") {
        const nextTool: ActivityToolItem = {
          id: p.id,
          name: p.name,
          argsJson: p.args_json,
          status: "running",
        };
        streamToolsRef.current = [...streamToolsRef.current, nextTool];
        setStreamTools(streamToolsRef.current);
      } else if (p.type === "tool_finished") {
        streamToolsRef.current = streamToolsRef.current.map((t) =>
          t.id === p.id
            ? {
                ...t,
                status: p.status,
                outputPreview: p.output_preview,
                durationMs: p.duration_ms,
              }
            : t
        );
        setStreamTools(streamToolsRef.current);
      }
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, []);

  useEffect(() => {
    const el = listRef.current;
    if (el && stickToBottomRef.current) {
      el.scrollTop = el.scrollHeight;
    }
  }, [messages.length, streamContent, streamThinking, streamTools.length]);

  const stageExternalFiles = async (fileList: FileList | File[]) => {
    const files = Array.from(fileList);
    if (files.length === 0) return;
    setStagingFiles(true);
    try {
      const stagedPaths: string[] = [];
      for (const file of files) {
        const buf = await file.arrayBuffer();
        const bytes = new Uint8Array(buf);
        let binary = "";
        const chunk = 0x8000;
        for (let i = 0; i < bytes.length; i += chunk) {
          binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
        }
        const b64 = btoa(binary);
        const savedPath = await invoke<string>("stage_uploaded_file", {
          filename: file.name || `capture-${Date.now()}.png`,
          base64Data: b64,
        });
        stagedPaths.push(savedPath);
      }
      if (stagedPaths.length > 0) {
        setPendingAttachments((prev) => Array.from(new Set([...prev, ...stagedPaths])));
      }
    } catch (err) {
      setError(locale === "es" ? `Error adjuntando archivo: ${String(err)}` : `Couldn't attach the file: ${String(err)}`);
    } finally {
      setStagingFiles(false);
    }
  };

  const handlePickFiles = async () => {
    try {
      const picked = await invoke<string[]>("pick_files", {
        initialDir: graphWorkspace && graphWorkspace !== "." ? graphWorkspace : null,
      });
      if (picked && picked.length > 0) {
        setPendingAttachments((prev) => Array.from(new Set([...prev, ...picked])));
      }
    } catch (err) {
      setError(String(err));
    }
  };

  const handlePickFolder = async () => {
    try {
      const picked = await invoke<string | null>("pick_folder", {
        initialDir: graphWorkspace && graphWorkspace !== "." ? graphWorkspace : null,
      });
      if (picked) {
        setPendingAttachments((prev) => Array.from(new Set([...prev, picked])));
      }
    } catch (err) {
      setError(String(err));
    }
  };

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
              content: locale === "es" ? "Generación detenida por el usuario." : "Generation stopped by the user.",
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

  const applyProposal = (message: ChatMsg, undo = false) => {
    const state = useGraphStore.getState();
    const current = exportWorkflow();
    const revision = workflowRevision(current);
    setError(null);
    if (state.activeHarnessTabId !== message.tabId || state.runStatus === "running") {
      setError(locale === "es"
        ? "Abre la pestaña original y detén cualquier ejecución antes de cambiar el flujo de trabajo."
        : "Open the original tab and stop any run before changing the workflow.");
      return;
    }
    const applied = message.applied;
    if (undo && applied) {
      if (revision !== applied.revision) {
        setError(locale === "es"
          ? "El flujo de trabajo cambió después de aplicar la propuesta. Deshacer reemplazaría esas ediciones."
          : "The workflow changed after the proposal was applied. Undo would replace those edits.");
        return;
      }
      onApplyGraph(applied.workflow, {
        isPatch: Boolean(message.patch),
        summary: locale === "es" ? "Cambios deshechos" : "Changes reverted",
        restore: applied,
      });
      setMessages((prev) => prev.map((item) => item.id === message.id ? { ...item, applied: undefined } : item));
      return;
    }
    if (applied) return;
    if (revision !== message.baseRevision) {
      setError(locale === "es"
        ? "El flujo de trabajo cambió desde que se pidió la propuesta. Pide una nueva propuesta para el grafo actual."
        : "The workflow changed since this proposal was requested. Ask for a new proposal for the current graph.");
      return;
    }
    const workflow = message.patch ? applyGraphPatch(current, message.patch) : message.workflow;
    if (!workflow) return;
    onApplyGraph(workflow, {
      isPatch: Boolean(message.patch),
      summary: message.patch?.summary || (message.patch ? summarizeGraphPatch(message.patch, locale) : undefined),
    });
    const snapshot = {
      revision: workflowRevision(exportWorkflow()),
      workflow: current,
      libraryName: state.savedLibraryName,
      dirty: state.dirty,
    };
    setMessages((prev) => prev.map((item) => item.id === message.id ? { ...item, applied: snapshot } : item));
  };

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
      `${locale === "es" ? "descripción" : "description"}: ${getNodeDescription(kind, locale)}`,
      `${locale === "es" ? "guía" : "guide"}: ${getNodeGuide(kind, locale) || "—"}`,
      `inputs: ${ports(bp.inputs)}`,
      `outputs: ${ports(bp.outputs)}`,
      `defaultConfig: ${JSON.stringify(bp.defaultConfig)}`,
    ].join("\n");
    return locale === "es"
      ? `Explícame el nodo «${label}»: qué es, para qué sirve, cómo se configura, cómo se conectan sus puertos y un ejemplo breve de uso en un flujo de trabajo. No modifiques el grafo.

Referencia del nodo:
${reference}`
      : `Explain the "${label}" node: what it is, what it's for, how to configure it, how its ports connect, and a short example of using it in a workflow. Don't modify the graph.

Node reference:
${reference}`;
  };

  sendPromptRef.current = (text: string) => sendPrompt(text);
  const L = (en: string, es: string) => (locale === "es" ? es : en);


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
