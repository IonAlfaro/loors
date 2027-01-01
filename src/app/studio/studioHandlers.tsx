/** What the studio's buttons and shortcuts do: run, stop, save, open, add nodes. */

import { useEffect, useMemo } from "react";
import { invoke } from "../../lib/bridge";
import { getHarnessReadiness } from "../../lib/harnessReadiness";
import { useGraphStore } from "../../store/useGraphStore";
import { NODE_BLUEPRINTS, type LoorsNodeKind } from "../../types/graph";
import { importWorkflowApp } from "../miniapps/workflowAppTransfer";
import type { StudioCore } from "./studioCore";
import { tr } from "../../translations/translate.ts";
import { useRunWorkflow } from "./useRunWorkflow";
import { useWorkflowSaving } from "./useWorkflowSaving";
import { openWorkflowWithFeedback } from "./workflowOpening";

export function useStudioHandlers(prev: StudioCore) {
  const {
    locale,
    setAppMode,
    screenToFlowPosition,
    setRightPanelTab,
    nodes,
    edges,
    addNode,
    activeHarnessTabId,
    createHarnessTab,
    loadTemplate,
    setLauncherOpen,
    setSelectedNodeId,
    importWorkflow,
    runStatus,
    setSettingsOpen,
    setSettingsTab,
    setRightPanelOpen,
    setBanner,
    setTriggerArmed,
    setQuickAdd,
  } = prev;
  const readiness = useMemo(() => getHarnessReadiness(nodes, edges, locale), [nodes, edges, locale]);

  const openSetupChecklist = () => {
    setRightPanelOpen(true);
    setRightPanelTab("inspector");
    setSelectedNodeId(null);
  };

  const launcherHandlers = {
    onBasic: () => {
      setLauncherOpen(false);
      createHarnessTab();
      setAppMode("harness");
      openSetupChecklist();
    },
    onTemplate: (templateId: string) => {
      void openWorkflowWithFeedback(() => {
        loadTemplate(templateId);
        setAppMode("harness");
        openSetupChecklist();
        setLauncherOpen(false);
      }).catch((error) => setBanner(error instanceof Error ? error.message : String(error)));
    },

  };

  const { handleRun } = useRunWorkflow({ prev });

  useEffect(() => {
    const onOpenModels = (ev: Event) => {
      const detail = (ev as CustomEvent<{ tab?: "local" | "discover" | "cloud"; nodeId?: string }>).detail;
      useGraphStore.getState().setModelPickNodeId(detail?.nodeId ?? null);
      setSettingsTab(detail?.tab === "cloud" ? "cloud" : "models");
      setSettingsOpen(true);
    };
    const onOpenRuntime = () => {
      setSettingsTab("runtime");
      setSettingsOpen(true);
    };
    const onRunWorkflow = (ev: Event) => {
      const detail = (ev as CustomEvent<{ startNodeId?: string; onlyStep?: Record<string, string> }>).detail;
      void handleRun(detail?.startNodeId, false, detail?.onlyStep);
    };
    window.addEventListener("loors:open-models-modal", onOpenModels);
    window.addEventListener("loors:open-runtime-modal", onOpenRuntime);
    window.addEventListener("loors:run-workflow", onRunWorkflow);
    return () => {
      window.removeEventListener("loors:open-models-modal", onOpenModels);
      window.removeEventListener("loors:open-runtime-modal", onOpenRuntime);
      window.removeEventListener("loors:run-workflow", onRunWorkflow);
    };
  });

  const stopRun = async (tabId: string) => {
    try {
      await invoke("stop_workflow", { tabId });
      return true;
    } catch {
      return false;
    }
  };

  const handleStop = async () => {
    // Triggers are shared by every tab: the run of a workflow that has none does not stop them.
    const state = useGraphStore.getState();
    const onlyRun = state.runStatus === "running" && !state.nodes.some((node) => node.data.kind === "trigger");
    if (!(await stopRun(activeHarnessTabId))) return false;
    if (onlyRun) return true;
    try {
      await invoke("stop_trigger_service");
      setTriggerArmed(false);
      return true;
    } catch {
      return false;
    }
  };

  const handleStopAgentFromTopbar = async () => {
    try {
      await invoke("stop_agent_turn");
    } catch {
      // ignore
    }
  };

  const handleUnloadModel = async () => {
    try {
      await invoke("unload_model");
      setBanner(tr(locale, "Model unloaded from VRAM."));
    } catch {
      // ignore
    }
  };

  const handleCanvasDrop = async (e: React.DragEvent) => {
    e.preventDefault();
    const droppedKind = e.dataTransfer.getData("application/loors-node-kind") as LoorsNodeKind;
    if (droppedKind && NODE_BLUEPRINTS[droppedKind]) {
      const flowPos = screenToFlowPosition({ x: e.clientX, y: e.clientY });
      addNode(droppedKind, flowPos);
      return;
    }

    const file = e.dataTransfer.files?.[0];
    if (!file) return;
    if (!file.name.toLowerCase().endsWith(".loorsapp") || file.size > 8 * 1024 * 1024) {
      setBanner(tr(locale, "Drop a valid .loorsapp file."));
      return;
    }
    try {
      await openWorkflowWithFeedback(async () => {
        const { workflow, application } = await importWorkflowApp(await file.text());
        importWorkflow(workflow, workflow.name, { external: true });
        setBanner(application
          ? tr(locale, "Application imported as a draft: {name}", { name: application.name })
          : tr(locale, "Imported: {name}", { name: workflow.name }));
      });
    } catch (err) {
      setBanner(err instanceof Error ? err.message : tr(locale, "Invalid workflow JSON."));
    }
  };

  const handlePaneDoubleClick = (e: React.MouseEvent) => {
    const target = e.target as HTMLElement;
    if (!target.classList.contains("react-flow__pane")) return;
    const flowPos = screenToFlowPosition({ x: e.clientX, y: e.clientY });
    setQuickAdd({
      screenX: e.clientX,
      screenY: e.clientY,
      flowPos,
      query: "",
    });
  };

  const isRunning = runStatus === "running";

  const saving = useWorkflowSaving({ prev, stopRun });
  return {
    readiness,
    openSetupChecklist,
    launcherHandlers,
    handleRun,
    handleStop,
    handleStopAgentFromTopbar,
    handleUnloadModel,
    handleCanvasDrop,
    handlePaneDoubleClick,
    isRunning,
    ...saving,
  };
}

export type StudioHandlers = ReturnType<typeof useStudioHandlers>;
