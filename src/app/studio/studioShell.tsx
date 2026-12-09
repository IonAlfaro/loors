import { useEffect } from "react";
import { invoke, ignoreFailure} from "../../lib/bridge";
import { Square } from "lucide-react";
import { useGraphStore } from "../../store/useGraphStore";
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
    handleStopAgentFromTopbar,
    handleSaveWorkflow,
  } = prev;
  // Auto-save active library workflow after 1.5s of inactivity when enabled in Settings
  useEffect(() => {
    if (!autoSaveHarnesses || !dirty || !savedLibraryName) return;
    const id = window.setTimeout(() => {
      void handleSaveWorkflow(true);
    }, 1500);
    return () => window.clearTimeout(id);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- the save handler changes every render; the timer must restart only when the edited document does
  }, [activeHarnessTabId, autoSaveHarnesses, dirty, savedLibraryName, nodes, edges, workflowName]);

  // Workflow keyboard shortcuts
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
                      : "Flujo de trabajo ejecutándose"
                    : runningHarnessCount > 1
                      ? `${runningHarnessCount} workflows running`
                      : "Workflow running"}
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
                  title={locale === "es" ? "Detener todos los flujos de trabajo" : "Stop all workflows"}
                  onClick={() => void invoke("stop_workflow", { tabId: null }).catch(ignoreFailure("stop all workflows"))}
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
    </div>
  );
  return {
    runningHarnessCount,
    anyHarnessRunning,
    statusCluster,
  };
}

export type StudioShell = ReturnType<typeof useStudioShell>;
