import { useEffect, useRef, useState } from "react";
import { Shield } from "lucide-react";
import { Reveal, useSteady } from "../../lib/motion";
import { getToolPresentation, summarizeToolArgs } from "../chatActivity/toolPresentation";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";
import { promptProgressFraction, usePromptProgress } from "./promptProgressStore";

// Same glyph cycle as the Claude CLI spinner.
const SPINNER_FRAMES = ["·", "✢", "✳", "∗", "✻", "✽", "✻", "∗", "✳", "✢"];

function TurnSpinner() {
  const [frame, setFrame] = useState(0);
  useEffect(() => {
    const timer = window.setInterval(() => setFrame((f) => (f + 1) % SPINNER_FRAMES.length), 120);
    return () => window.clearInterval(timer);
  }, []);
  return <span className="agent-turn-spinner" aria-hidden="true">{SPINNER_FRAMES[frame]}</span>;
}

function TurnElapsed({ since }: { since: number }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  const secs = Math.floor((now - since) / 1000);
  if (secs < 2) return null;
  return <span className="agent-turn-elapsed">{secs < 60 ? `${secs}s` : `${Math.floor(secs / 60)}m ${secs % 60}s`}</span>;
}

const compactTokens = (n: number) => (n >= 10_000 ? `${(n / 1000).toFixed(n >= 100_000 ? 0 : 1)}k` : n.toLocaleString());

interface Status {
  key: string;
  label: string;
  detail?: string;
  /** 0..1, or null for work whose length is not known. */
  progress?: number | null;
  waiting?: boolean;
}

/** What the agent is doing right now, from the most specific thing known about it. */
function describe(ctx: AgentWorkspaceCtx, prefill: ReturnType<typeof usePromptProgress>): Status {
  const { locale, session, permissionReq, pendingQuestion, harnessProgress, modelLoadProgress } = ctx;
  const es = locale === "es";
  if (permissionReq) return { key: "permission", label: es ? "Esperando tu permiso" : "Waiting for your approval", waiting: true };
  if (pendingQuestion) return { key: "question", label: es ? "Esperando tu respuesta" : "Waiting for your answer", waiting: true };
  if (prefill) {
    const done = Math.max(0, prefill.processed - prefill.cache);
    const work = Math.max(0, prefill.total - prefill.cache);
    const cached = prefill.cache > 0 ? ` · ${compactTokens(prefill.cache)} ${es ? "en caché" : "cached"}` : "";
    return {
      key: "prefill",
      label: es ? "Procesando prompt…" : "Processing prompt…",
      progress: promptProgressFraction(prefill),
      detail: `${compactTokens(done)} / ${compactTokens(work)} tokens${cached}`,
    };
  }
  const last = session.messages[session.messages.length - 1];
  const tool = last?.role === "assistant" ? last.toolCalls.filter((call) => call.status === "running").pop() : undefined;
  if (tool) {
    return { key: `tool:${tool.id}`, label: `${getToolPresentation(tool.name, true, locale).verb}…`, detail: summarizeToolArgs(tool.argsJson) };
  }
  if (last?.role !== "assistant" && modelLoadProgress && ["unloading", "starting", "loading"].includes(modelLoadProgress.stage)) {
    return { key: "load", label: modelLoadProgress.message, progress: modelLoadProgress.percent == null ? null : modelLoadProgress.percent / 100 };
  }
  const progress = harnessProgress[session.id];
  const detail = progress?.task_title ?? undefined;
  if (progress?.phase === "verifying") return { key: "verifying", label: es ? "Verificando…" : "Verifying…", detail };
  if (progress?.phase === "recovering") return { key: "recovering", label: es ? "Replanteando estrategia…" : "Recovering strategy…", detail };
  if (last?.role === "assistant" && last.content && !last.toolCalls.length) return { key: "writing", label: es ? "Escribiendo…" : "Writing…", detail };
  // Before the first phase or token the backend is evaluating the prompt, which can take long on local models.
  if (!progress && last?.role === "user") return { key: "prefill", label: es ? "Procesando prompt…" : "Processing prompt…", progress: null };
  return { key: "thinking", label: es ? "Pensando…" : "Thinking…", detail };
}

function RunningStatus({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const prefill = usePromptProgress(ctx.session.id);
  const current = describe(ctx, prefill);
  // Asking the person is shown at once; quick tools must not make the line flicker.
  const status = useSteady(current, current.key, current.waiting ? 0 : 420);
  const percent = status.progress == null ? null : Math.floor(status.progress * 100);
  const [startedAt] = useState(() => Date.now());
  return (
    <>
      {status.waiting ? <span className="agent-turn-spinner is-waiting" aria-hidden="true"><Shield size={13} /></span> : <TurnSpinner />}
      <span key={status.key} className="agent-turn-now" role="status">
        <span className={`agent-turn-status-label${status.waiting ? " is-waiting" : " is-shimmer"}`}>{status.label}</span>
        {status.progress !== undefined && (
          <span className={`agent-prompt-progress-bar${percent === null ? " is-indeterminate" : ""}`}
            role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}>
            <span style={percent === null ? undefined : { width: `${(status.progress ?? 0) * 100}%` }} />
          </span>
        )}
        {percent !== null && <span className="agent-turn-elapsed">{percent}%</span>}
        {status.detail && <span className="agent-turn-status-detail" title={status.detail}>{status.detail}</span>}
      </span>
      <TurnElapsed since={startedAt} />
    </>
  );
}

/**
 * One line above the composer that says what the agent is doing. It has its own place, so it
 * neither moves with the text nor disappears when reading further up.
 */
export function TurnStatus({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, session, isCurrentRunning, runningTasks, handleOpenRightTab, rightPanelOpen, rightPanelTab } = ctx;
  const es = locale === "es";
  const turn = useRef(0);
  const wasRunning = useRef(isCurrentRunning);
  if (isCurrentRunning && !wasRunning.current) turn.current += 1;
  wasRunning.current = isCurrentRunning;
  return (
    <div className="agent-turn-dock">
      <Reveal open={isCurrentRunning || runningTasks > 0} appear>
        <div className="agent-turn-status is-running">
          {isCurrentRunning ? <RunningStatus key={`${session.id}:${turn.current}`} ctx={ctx} /> : (
            <>
              <TurnSpinner />
              <span className="agent-turn-status-label" role="status">
                {es
                  ? `${runningTasks} en segundo plano; el agente continuará al terminar`
                  : `${runningTasks} running in the background; the agent continues when done`}
              </span>
              <button type="button" className="btn-mini"
                onClick={() => { if (!rightPanelOpen || rightPanelTab !== "terminals") void handleOpenRightTab("terminals"); }}>
                {es ? "Ver" : "View"}
              </button>
            </>
          )}
        </div>
      </Reveal>
    </div>
  );
}
