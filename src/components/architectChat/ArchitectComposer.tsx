import { useState } from "react";
import { ArrowUp, Check, ChevronDown, ChevronRight, ChevronUp, Cloud, FolderPlus, Paperclip, RefreshCw, Square, X } from "lucide-react";
import { ReasoningEffortSelect } from "../ChatActivity";
import { DictationButton } from "../DictationButton";
import type { ArchitectChatState } from "./useArchitectChatState";
import { getAttachTag } from "./useArchitectChatState";

export function ArchitectComposer({ s }: { s: ArchitectChatState }) {
  const {
    t,
    setGlobalActiveModelPath,
    input,
    setInput,
    sending,
    pendingAttachments,
    setPendingAttachments,
    stagingFiles,
    localModels,
    cloudProviders,
    setOverrideModel,
    modelMenuOpen,
    setModelMenuOpen,
    modelMenuRef,
    reasoningEffort,
    setReasoningEffort,
    inputRef,
    activeModelPath,
    stageExternalFiles,
    handlePickFiles,
    handlePickFolder,
    sendPrompt,
    handleStop,
    L,
  } = s;
  // Providers can list hundreds of models: let each group fold. Big groups start folded unless
  // the active model lives in them; a click always wins over that default.
  const [groupOpen, setGroupOpen] = useState<Record<string, boolean>>({});
  const isGroupOpen = (id: string, count: number, hasActive: boolean) =>
    groupOpen[id] ?? (count <= 12 || hasActive);
  const groupTitle = (id: string, label: string, count: number, hasActive: boolean) => {
    const open = isGroupOpen(id, count, hasActive);
    return (
      <button
        type="button"
        className="effort-popover-title effort-group-toggle"
        aria-expanded={open}
        onClick={() => setGroupOpen((prev) => ({ ...prev, [id]: !open }))}
      >
        {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
        <span>{label}</span>
        <span className="effort-group-count">{count}</span>
      </button>
    );
  };
  return (
    <>
      {(pendingAttachments.length > 0 || stagingFiles) && (
        <div className="composer-attachments-tray architect-att-tray">
          {pendingAttachments.map((att) => {
            const badge = getAttachTag(att);
            const name = att.split(/[\\/]/).pop() ?? att;
            return (
              <span key={att} className="attachment-chip" title={att}>
                <span className={`attachment-ext-badge ${badge.cls}`}>
                  {badge.tag}
                </span>
                <span className="truncate-text" style={{ maxWidth: 140 }}>
                  {name}
                </span>
                <button
                  type="button"
                  title={L("Remove attachment", "Quitar adjunto")}
                  onClick={() =>
                    setPendingAttachments((prev) => prev.filter((x) => x !== att))
                  }
                >
                  <X size={12} />
                </button>
              </span>
            );
          })}
          {stagingFiles && (
            <span className="attachment-chip">
              <RefreshCw size={12} className="spin" />
              <span>{L("Processing…", "Procesando…")}</span>
            </span>
          )}
        </div>
      )}

      <div className="architect-composer-box">
        <textarea
          ref={inputRef}
          rows={2}
          placeholder={
            sending
              ? t("architect.queuePlaceholder")
              : t("architect.placeholder")
          }
          value={input}
          onChange={(e) => setInput(e.target.value)}
          onPaste={(e) => {
            if (e.clipboardData?.files && e.clipboardData.files.length > 0) {
              e.preventDefault();
              void stageExternalFiles(e.clipboardData.files);
            }
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              void sendPrompt(input);
            }
          }}
        />
        <div className="architect-composer-bar">
          <div className="architect-attach-actions" style={{ minWidth: 0, flex: 1 }}>
            <button
              type="button"
              className="composer-icon-pill"
              title={L("Attach files or images", "Adjuntar archivos o imágenes")}
              aria-label={L("Attach files or images", "Adjuntar archivos o imágenes")}
              onClick={() => void handlePickFiles()}
            >
              <Paperclip size={14} />
            </button>
            <button
              type="button"
              className="composer-icon-pill"
              title={L("Attach a project folder", "Adjuntar carpeta de proyecto")}
              aria-label={L("Attach a project folder", "Adjuntar carpeta de proyecto")}
              onClick={() => void handlePickFolder()}
            >
              <FolderPlus size={14} />
            </button>

            <div className="composer-model-wrap" ref={modelMenuRef} style={{ minWidth: 0 }}>
              <button
                type="button"
                className={`effort-pill-btn${activeModelPath ? "" : " is-empty"}`}
                title={activeModelPath || L("Choose model", "Elegir modelo")}
                onClick={() => setModelMenuOpen((v) => !v)}
              >
                {activeModelPath.startsWith("cloud::") && (
                  <Cloud size={12} className="u-info u-shrink-0" />
                )}
                <span className="truncate-text">
                  {activeModelPath
                    ? activeModelPath.startsWith("cloud::")
                      ? activeModelPath.split("::").slice(2).join("::")
                      : (activeModelPath.split(/[\\/]/).pop() ?? activeModelPath).replace(/\.gguf$/i, "")
                    : t("agent.chooseModel")}
                </span>
                <ChevronUp size={12} className="u-subtle u-shrink-0" />
              </button>

              {modelMenuOpen && (
                <div
                  className="effort-popover"
                  role="menu"
                  style={{ minWidth: 250, maxHeight: 280, overflowY: "auto" }}
                >
                  {cloudProviders
                    .filter((p) => p.enabled && p.models.length > 0)
                    .map((p) => {
                      const hasActive = p.models.some((mid) => activeModelPath === `cloud::${p.id}::${mid}`);
                      return (
                      <div key={p.id}>
                        {groupTitle(`cloud:${p.id}`, p.name, p.models.length, hasActive)}
                        {isGroupOpen(`cloud:${p.id}`, p.models.length, hasActive) && p.models.map((mid) => {
                          const uri = `cloud::${p.id}::${mid}`;
                          const active = activeModelPath === uri;
                          return (
                            <button
                              key={uri}
                              type="button"
                              role="menuitem"
                              className={`effort-pop-item ${active ? "active" : ""}`}
                              onClick={() => {
                                setOverrideModel(uri);
                                setGlobalActiveModelPath(uri);
                                setModelMenuOpen(false);
                              }}
                            >
                              <div className="effort-pop-item-text">
                                <span className="effort-pop-item-label truncate-text">{mid}</span>
                              </div>
                              {active && <Check size={12} className="u-accent-fg u-shrink-0" />}
                            </button>
                          );
                        })}
                      </div>
                      );
                    })}

                  {localModels.length > 0 && (
                    <div>
                      {groupTitle("local", L("Local models (GGUF)", "Modelos locales (GGUF)"), localModels.length,
                        localModels.some((m) => m.path === activeModelPath))}
                      {isGroupOpen("local", localModels.length, localModels.some((m) => m.path === activeModelPath)) && localModels.map((m) => {
                        const active = activeModelPath === m.path;
                        return (
                          <button
                            key={m.path}
                            type="button"
                            role="menuitem"
                            className={`effort-pop-item ${active ? "active" : ""}`}
                            onClick={() => {
                              setOverrideModel(m.path);
                              setGlobalActiveModelPath(m.path);
                              setModelMenuOpen(false);
                            }}
                          >
                            <div className="effort-pop-item-text">
                              <span className="effort-pop-item-label truncate-text">
                                {m.name.replace(/\.gguf$/i, "")}
                              </span>
                              <span className="effort-pop-item-desc">
                                {(m.size_mb / 1024).toFixed(1)} GB
                              </span>
                            </div>
                            {active && <Check size={12} className="u-accent-fg u-shrink-0" />}
                          </button>
                        );
                      })}
                    </div>
                  )}

                  {localModels.length === 0 &&
                    !cloudProviders.some((p) => p.enabled && p.models.length > 0) && (
                      <div style={{ padding: "8px 10px", fontSize: 11.5, color: "var(--muted)" }}>
                        {L("No local models or connected APIs.", "No hay modelos locales ni APIs conectadas.")}
                      </div>
                    )}

                  <button
                    type="button"
                    role="menuitem"
                    className="effort-pop-item"
                    onClick={() => {
                      setModelMenuOpen(false);
                      window.dispatchEvent(
                        new CustomEvent("loors:open-models-modal", {
                          detail: { tab: "cloud" },
                        })
                      );
                    }}
                  >
                    <div className="effort-pop-item-text">
                      <span className="effort-pop-item-label u-info">
                        {L("Set up models or APIs…", "Configurar modelos o APIs…")}
                      </span>
                    </div>
                  </button>
                </div>
              )}
            </div>

            <ReasoningEffortSelect
              value={reasoningEffort}
              modelPath={activeModelPath}
              onChange={(next) => {
                setReasoningEffort(next);
                try {
                  localStorage.setItem("loors_architect_effort", next);
                } catch {
                  // ignore
                }
              }}
            />
          </div>
          <div className="composer-action-group">
            <DictationButton buttonClass="composer-icon-pill" inputRef={inputRef} onDictated={setInput} />
            {sending && (
              <button
                type="button"
                className="composer-send-btn is-stop"
                title={L("Stop", "Detener")}
                aria-label={L("Stop", "Detener")}
                onClick={() => void handleStop()}
              >
                <Square size={12} fill="currentColor" />
              </button>
            )}
            {(!sending || input.trim().length > 0 || pendingAttachments.length > 0) && (
              <button
                type="button"
                className="composer-send-btn"
                title={sending ? L("Queue message", "Encolar mensaje") : L("Send", "Enviar")}
                aria-label={sending ? L("Queue message", "Encolar mensaje") : L("Send", "Enviar")}
                disabled={!input.trim() && pendingAttachments.length === 0}
                onClick={() => void sendPrompt(input)}
              >
                <ArrowUp size={16} strokeWidth={2.3} />
              </button>
            )}
          </div>
        </div>
      </div>
    </>
  );
}
