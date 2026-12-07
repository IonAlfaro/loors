import { useEffect } from "react";
import { invoke, ignoreFailure} from "../../lib/bridge";
import { RefreshCw, Square, X } from "lucide-react";
import { useGraphStore } from "../../store/useGraphStore";
import { parseGgufMetadata } from "../../types/graph";
import type { StudioCore } from "./studioCore";
import type { StudioHandlers } from "./studioHandlers";

export function useStudioShell(prev: StudioCore & StudioHandlers) {
  const {
    locale,
    appMode,
    setAppMode,
    agentRunning,
    agentActiveTitle,
    workflowName,
    nodes,
    edges,
    harnessTabs,
    activeHarnessTabId,
    savedLibraryName,
    dirty,
    autoSaveHarnesses,
    runStatus,
    loadedModelName,
    loadedContextSize,
    modelLoadProgress,
    activeRuntimeLabel,
    handleStopAgentFromTopbar,
    handleUnloadModel,
    handleSaveWorkflow,
  } = prev;
  // Auto-save active library harness after 1.5s of inactivity when enabled in Settings
  useEffect(() => {
    if (!autoSaveHarnesses || !dirty || !savedLibraryName) return;
    const id = window.setTimeout(() => {
      void handleSaveWorkflow(true);
    }, 1500);
    return () => window.clearTimeout(id);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- the save handler changes every render; the timer must restart only when the edited document does
  }, [activeHarnessTabId, autoSaveHarnesses, dirty, savedLibraryName, nodes, edges, workflowName]);

  // Harness keyboard shortcuts
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (appMode !== "harness" || !(e.ctrlKey || e.metaKey) || e.altKey) return;
      if (e.defaultPrevented || e.isComposing || document.querySelector("dialog.loors-dialog[open]")) return;
      const key = e.key.toLowerCase();
      if (key === "s") {
        e.preventDefault();
        void handleSaveWorkflow(false);
        return;
      }
      if (key !== "z" && key !== "y") return;
      if (e.target instanceof HTMLElement
        && (e.target.isContentEditable || e.target.closest("input, textarea, select, [role='textbox']"))) return;

      e.preventDefault();
      const store = useGraphStore.getState();
      if (key === "y" || e.shiftKey) store.redoGraphEdit();
      else store.undoGraphEdit();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- the handler is read at key-press time; re-binding the listener on every render is not needed
  }, [activeHarnessTabId, appMode, locale]);

  const runningHarnessCount = harnessTabs.filter(
    (tab) => (tab.id === activeHarnessTabId ? runStatus : tab.runStatus) === "running"
  ).length;
  const anyHarnessRunning = runningHarnessCount > 0;

  const statusCluster = (
    <div className="header-status">
            {appMode === "agent" && anyHarnessRunning && (
              <div className="bg-run-pill is-harness">
                <span className="live-pulse" />
                <span>
                  {locale === "es"
                    ? runningHarnessCount > 1
                      ? `${runningHarnessCount} arneses ejecutándose`
                      : "Arnés ejecutándose"
                    : runningHarnessCount > 1
                      ? `${runningHarnessCount} harnesses running`
                      : "Harness running"}
                </span>
                <button
                  type="button"
                  className="bg-pill-link"
                  onClick={() => setAppMode("harness")}
                >
                  {locale === "es" ? "Ver" : "View"}
                </button>
                <button
                  type="button"
                  className="vram-unload"
                  title={locale === "es" ? "Detener todos los arneses" : "Stop all harnesses"}
                  onClick={() => void invoke("stop_workflow", { tabId: null }).catch(ignoreFailure("stop all harnesses"))}
                >
                  <Square size={12} />
                </button>
              </div>
            )}
  
            {appMode === "harness" && agentRunning && (
              <div className="bg-run-pill is-agent">
                <span className="live-pulse" />
                <span className="truncate-text" style={{ maxWidth: 160 }}>
                  {locale === "es" ? "Agente" : "Agent"}: {agentActiveTitle || (locale === "es" ? "respondiendo" : "responding")}
                </span>
                <button
                  type="button"
                  className="bg-pill-link"
                  onClick={() => setAppMode("agent")}
                >
                  {locale === "es" ? "Ver" : "View"}
                </button>
                <button
                  type="button"
                  className="vram-unload"
                  title={locale === "es" ? "Detener agente" : "Stop agent"}
                  aria-label={locale === "es" ? "Detener agente" : "Stop agent"}
                  onClick={() => void handleStopAgentFromTopbar()}
                >
                  <Square size={12} />
                </button>
              </div>
            )}
            {modelLoadProgress &&
            (modelLoadProgress.stage === "unloading" ||
              modelLoadProgress.stage === "starting" ||
              modelLoadProgress.stage === "loading") ? (
              <div
                className="model-vram-pill is-loading-model"
                title={modelLoadProgress.message}
              >
                <RefreshCw size={12} className="spin u-info u-shrink-0" />
                <div className="topbar-load-col">
                  <div className="topbar-load-row">
                    <span className="model-vram-name truncate-text" style={{ maxWidth: 160 }}>
                      {modelLoadProgress.stage === "unloading"
                        ? locale === "es"
                          ? `Liberando ${parseGgufMetadata(modelLoadProgress.model_name).baseName}…`
                          : `Unloading ${parseGgufMetadata(modelLoadProgress.model_name).baseName}…`
                        : modelLoadProgress.message.startsWith("Restoring previous model")
                          ? locale === "es"
                            ? `No se pudo cargar el nuevo modelo; restaurando ${parseGgufMetadata(modelLoadProgress.model_name).baseName}`
                            : `The new model failed to load; restoring ${parseGgufMetadata(modelLoadProgress.model_name).baseName}`
                        : locale === "es"
                          ? `Cargando ${parseGgufMetadata(modelLoadProgress.model_name).baseName}`
                          : `Loading ${parseGgufMetadata(modelLoadProgress.model_name).baseName}`}
                    </span>
                    {modelLoadProgress.percent != null && (
                      <span className="topbar-load-pct tabular-nums">
                        {modelLoadProgress.percent}%
                      </span>
                    )}
                  </div>
                  <div className="topbar-load-track">
                    <div
                      className="topbar-load-fill"
                      style={{ width: `${Math.max(4, modelLoadProgress.percent ?? 10)}%` }}
                    />
                  </div>
                </div>
              </div>
            ) : loadedModelName ? (
              (() => {
                const meta = parseGgufMetadata(loadedModelName);
                const loadedLabel = locale === "es" ? "Cargado" : "Loaded";
                return (
                  <div
                    className="model-vram-pill"
                    title={`${loadedLabel}: ${loadedModelName} (${loadedContextSize ?? ""} ctx · ${activeRuntimeLabel})`}
                  >
                    <span className="model-vram-indicator" aria-hidden="true" />
                    <span className="model-vram-name">{loadedLabel}: {meta.baseName}</span>
                    <span className="runtime-mini-tag">{activeRuntimeLabel}</span>
                    <button
                      type="button"
                      className="vram-unload"
                      title={locale === "es" ? "Liberar modelo de la VRAM" : "Unload model from VRAM"}
                      onClick={handleUnloadModel}
                    >
                      <X size={12} />
                    </button>
                  </div>
                );
              })()
            ) : null}
    </div>
  );
  return {
    runningHarnessCount,
    anyHarnessRunning,
    statusCluster,
  };
}

export type StudioShell = ReturnType<typeof useStudioShell>;
