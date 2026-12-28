import { useEffect, useMemo, useState } from "react";
import { invoke } from "../../lib/bridge";
import { getHarnessReadiness } from "../../lib/harnessReadiness";
import { freeName } from "../../lib/freeName";
import { takenWorkflowNames } from "../../store/harnessTabsSlice";
import { useGraphStore } from "../../store/useGraphStore";
import { NODE_BLUEPRINTS, parseCloudModelPath, parseWorkflowJson, remoteCloudModelsInNodes, validateGraphBeforeRun, workflowRevision, type LoorsNodeKind } from "../../types/graph";
import type { StudioCore } from "./studioCore";

export function useStudioHandlers(prev: StudioCore) {
  const {
    locale,
    screenToFlowPosition,
    harnessViewports,
    setRightPanelTab,
    setWorkflowName,
    nodes,
    edges,
    addNode,
    activeHarnessTabId,
    createHarnessTab,
    loadTemplate,
    setArchitectSeedPrompt,
    setLauncherOpen,
    closeHarnessTab,
    autoSaveHarnesses,
    setSelectedNodeId,
    exportWorkflow,
    importWorkflow,
    selectedBackend,
    runStatus,
    prepareRun,
    applyEngineEvent,
    updateNodeConfig,
    setConsoleOpen,
    setSettingsOpen,
    setSettingsTab,
    setRightPanelOpen,
    setBanner,
    setPendingHarnessClose,
    setCloseError,
    setClosingHarnessId,
    closeInProgress,
    saveQueue,
    setTriggerArmed,
    setQuickAdd,
  } = prev;
  const readiness = useMemo(() => getHarnessReadiness(nodes, edges, locale), [nodes, edges, locale]);

  const openSetupChecklist = () => {
    setRightPanelOpen(true);
    setRightPanelTab("inspector");
    setSelectedNodeId(null);
  };

  const harnessNameFrom = (text: string) =>
    text
      .normalize("NFD")
      .replace(/\p{Diacritic}/gu, "")
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, " ")
      .trim()
      .split(" ")
      .slice(0, 5)
      .join("-") || (locale === "es" ? "nuevo-flujo" : "new-workflow");

  const launcherHandlers = {
    onBasic: () => {
      setLauncherOpen(false);
      createHarnessTab();
      openSetupChecklist();
    },
    onTemplate: (templateId: string, useDemo: boolean) => {
      setLauncherOpen(false);
      loadTemplate(templateId, useDemo);
      openSetupChecklist();
    },
    onDescribe: (description: string) => {
      setLauncherOpen(false);
      createHarnessTab();
      const state = useGraphStore.getState();
      setWorkflowName(freeName(harnessNameFrom(description), takenWorkflowNames(state, state.activeHarnessTabId)));
      setSelectedNodeId(null);
      setRightPanelOpen(true);
      setRightPanelTab("architect");
      setArchitectSeedPrompt(description, true);
    },
  };

  const handleRun = async (startNodeId?: string, testOnly = false, onlyStep?: Record<string, string>) => {
    if (!useGraphStore.getState().activeHarnessTabId) return;
    setBanner(null);

    // No need to stop the agent: on the same model they share the local runtime, and a harness
    // that needs another local model waits for its turn (shown under the memory icon).

    let graph = exportWorkflow();

    // A workflow imported from outside may name cloud models: running it sends
    // prompts and workspace content to those providers on the user's own keys.
    // Ask once per imported workflow, listing the models it uses now.
    const reviewTabId = useGraphStore.getState().activeHarnessTabId;
    if (useGraphStore.getState().cloudReviewByTab[reviewTabId]) {
      const models = remoteCloudModelsInNodes(graph.nodes);
      if (models.length > 0) {
        const list = models
          .map((m) => {
            const parsed = parseCloudModelPath(m);
            return `  • ${parsed ? `${parsed.providerId} · ${parsed.modelId}` : m}`;
          })
          .join("\n");
        const proceed = window.confirm(
          locale === "es"
            ? `Este flujo de trabajo viene de fuera de Loors y usa modelos cloud:\n${list}\n\nAl ejecutarlo, sus prompts y el contenido del workspace que procese se enviarán a estos proveedores, y se gastará crédito de tus API keys.\n\n¿Ejecutarlo?`
            : `This workflow came from outside Loors and uses cloud models:\n${list}\n\nRunning it sends its prompts and the workspace content it processes to these providers, and spends credit on your API keys.\n\nRun it?`
        );
        if (!proceed) return;
      }
      useGraphStore.getState().acknowledgeCloudReview(reviewTabId);
    }

    // Prevent accidentally running on "." (loors/src-tauri) — prompt user to pick a real project folder first
    const ti = graph.nodes.find((n) => n.data.kind === "task_input");
    const ws = String(ti?.data.config.workspace ?? "").trim();
    if (ti && (ws === "" || ws === ".")) {
      try {
        const picked = await invoke<string | null>("pick_folder", { initialDir: null });
        if (!picked) {
          setBanner(locale === "es" ? "Elige una carpeta de proyecto antes de ejecutar." : "Choose a project folder before running.");
          return;
        }
        updateNodeConfig(ti.id, { workspace: picked });
        graph = {
          ...graph,
          nodes: graph.nodes.map((n) =>
            n.id === ti.id
              ? { ...n, data: { ...n.data, config: { ...n.data.config, workspace: picked } } }
              : n
          ),
        };
      } catch {
        // fallback if picker unavailable
      }
    }

    const issues = validateGraphBeforeRun(graph.nodes, graph.edges, locale);
    if (issues.length > 0) {
      setBanner(`${issues[0].title}: ${issues[0].message}`);
      if (issues[0].nodeId) setSelectedNodeId(issues[0].nodeId);
      else setSelectedNodeId(null);
      setRightPanelOpen(true);
      setRightPanelTab("inspector");
      return;
    }

    try {
      const trigNode = graph.nodes.find((n) => n.data.kind === "trigger");
      // A trigger workflow is armed by Run; "Test now" and "Run from here" run it once instead.
      if (trigNode && !testOnly && !startNodeId) {
        const tType = String(trigNode.data.config.triggerType ?? "webhook");
        const port = Number(trigNode.data.config.webhookPort ?? 14290);
        const mins = Math.max(1, Number(trigNode.data.config.intervalMinutes ?? 30));
        if (tType === "telegram") {
          const botToken = String(trigNode.data.config.botToken ?? "").trim();
          const allowedChatId = String(trigNode.data.config.allowedChatId ?? "").trim();
          await invoke("start_telegram_trigger", {
            botToken,
            allowedChatId,
            graph,
            backend: selectedBackend,
          });
          setTriggerArmed(true);
          setConsoleOpen(true);
          setBanner(locale === "es"
            ? "Bot de Telegram escuchando mensajes. Envía un mensaje a tu bot para iniciar el flujo de trabajo."
            : "Telegram bot is listening. Send your bot a message to trigger the workflow.");
          return;
        }
        if (tType === "cron") {
          const cronExpr = String(trigNode.data.config.cronExpr ?? "0 * * * *").trim();
          await invoke("start_cron_trigger", {
            cronExpr,
            graph,
            backend: selectedBackend,
          });
          setTriggerArmed(true);
          setConsoleOpen(true);
          setBanner(locale === "es"
            ? `Trigger Cron activo (${cronExpr} UTC). El flujo de trabajo se disparará automáticamente en cada programación.`
            : `Cron trigger active (${cronExpr} UTC). The workflow will fire automatically on schedule.`);
          return;
        }
        if (tType === "email") {
          await invoke("start_email_trigger", {
            graph,
            backend: selectedBackend,
          });
          setTriggerArmed(true);
          setConsoleOpen(true);
          setBanner(locale === "es"
            ? "Trigger de Email activo y escuchando nuevos correos."
            : "Email trigger active and listening for incoming emails.");
          return;
        }
        if (tType === "slack") {
          await invoke("start_slack_trigger", { graph, backend: selectedBackend });
          setTriggerArmed(true);
          setConsoleOpen(true);
          setBanner(locale === "es"
            ? "Trigger de Slack activo y escuchando mensajes."
            : "Slack trigger active and listening for messages.");
          return;
        }
        if (tType === "interval") {
          await invoke("start_interval_trigger", {
            minutes: mins,
            graph,
            backend: selectedBackend,
          });
          setTriggerArmed(true);
          setConsoleOpen(true);
          setBanner(locale === "es"
            ? `Trigger activo: se ejecutará cada ${mins} min.`
            : `Trigger active: it will run every ${mins} min.`);
        } else {
          const authToken = String(trigNode.data.config.webhookToken ?? "").trim();
          await invoke("start_webhook_trigger", {
            port,
            graph,
            backend: selectedBackend,
            authToken,
          });
          setTriggerArmed(true);
          setConsoleOpen(true);
          setBanner(locale === "es"
            ? `Webhook activo en el puerto ${port}.`
            : `Webhook active on port ${port}.`);
        }
        return;
      }

      prepareRun();
      // In the web panel the `run_started` event can be lost; the answer brings the id anyway.
      const started = (runId: string) => {
        const state = useGraphStore.getState();
        const tab = state.activeHarnessTabId === activeHarnessTabId
          ? state
          : state.harnessTabs.find((candidate) => candidate.id === activeHarnessTabId);
        if (tab?.runStatus === "running" && !tab.activeRunId) {
          applyEngineEvent({ type: "run_started", tabId: activeHarnessTabId, run_id: runId, workflow_name: graph.name });
        }
      };
      // "Test this step" runs `startNodeId` alone, with what earlier steps produced before.
      if (onlyStep && startNodeId) {
        started(await invoke<string>("test_step", {
          graph,
          backend: selectedBackend,
          nodeId: startNodeId,
          outputs: onlyStep,
          tabId: activeHarnessTabId,
        }));
        return;
      }
      started(await invoke<string>("start_workflow", {
        graph,
        backend: selectedBackend,
        startNodeId: startNodeId ?? null,
        tabId: activeHarnessTabId,
      }));
    } catch (err) {
      setBanner(
        typeof err === "string"
          ? err
          : locale === "es"
            ? "Ejecuta Loors con Tauri (`npm run tauri dev`) para lanzar el motor Rust."
            : "Run Loors with Tauri (`npm run tauri dev`) to start the Rust engine."
      );
      applyEngineEvent({
        type: "run_finished",
        tabId: activeHarnessTabId,
        run_id: "local",
        outcome: "failed",
        total_iterations: 0,
        summary: "Backend Tauri no disponible en modo navegador.",
      });
    }
  };

  useEffect(() => {
    const onOpenModels = (ev: Event) => {
      const detail = (ev as CustomEvent<{ tab?: "local" | "discover" | "cloud" }>).detail;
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

  const handleStop = async (targetTabId?: string) => {
    const tid = targetTabId ?? activeHarnessTabId;
    try {
      await invoke("stop_workflow", { tabId: tid });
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
      setBanner(locale === "es" ? "Modelo descargado de la VRAM." : "Model unloaded from VRAM.");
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
    if (!file.name.endsWith(".json")) {
      setBanner(locale === "es" ? "Arrastra un archivo .loors.json válido." : "Drop a valid .loors.json file.");
      return;
    }
    try {
      const parsed = parseWorkflowJson(await file.text());
      importWorkflow(parsed, null, { external: true });
      setBanner(locale === "es" ? `Flujo de trabajo importado: ${parsed.name}` : `Workflow imported: ${parsed.name}`);
    } catch (err) {
      setBanner(err instanceof Error ? err.message : locale === "es" ? "JSON de flujo de trabajo inválido." : "Invalid workflow JSON.");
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

  const [justSaved, setJustSaved] = useState(false);

  const getHarnessSnapshot = (tabId: string) => {
    const state = useGraphStore.getState();
    if (!tabId) return undefined;
    return tabId === state.activeHarnessTabId
      ? state
      : state.harnessTabs.find((tab) => tab.id === tabId);
  };

  const saveHarness = (tabId: string, fromArchitect = false) => {
    const revision = (snapshot: NonNullable<ReturnType<typeof getHarnessSnapshot>>) =>
      workflowRevision({ schemaVersion: 1, name: snapshot.workflowName, nodes: snapshot.nodes, edges: snapshot.edges });
    const applied = fromArchitect ? getHarnessSnapshot(tabId) : null;
    const save = saveQueue.current.then(async () => {
      const snapshot = getHarnessSnapshot(tabId);
      if (!snapshot) return false;
      if (applied && (revision(snapshot) !== revision(applied)
        || snapshot.savedLibraryName !== applied.savedLibraryName)) return false;
      const linkedName = snapshot.savedLibraryName;
      const workflowName = snapshot.workflowName.trim() || linkedName || "workflow";
      const name = linkedName || workflowName;
      const path = await invoke<string>("save_workflow_to_library", {
        name,
        createOnly: !linkedName,
        content: JSON.stringify({
          schemaVersion: 1,
          name: workflowName,
          exportedAt: new Date().toISOString(),
          nodes: snapshot.nodes,
          edges: snapshot.edges,
        }, null, 2),
      });
      const link = (patch: { savedLibraryName: string; dirty?: boolean }) => {
        const state = useGraphStore.getState();
        useGraphStore.setState({
          ...(state.activeHarnessTabId === tabId ? patch : {}),
          harnessTabs: state.harnessTabs.map((tab) => tab.id === tabId ? { ...tab, ...patch } : tab),
        });
      };
      const current = getHarnessSnapshot(tabId);
      if (!current) return false;
      const unchanged = current.savedLibraryName === linkedName && (fromArchitect
        ? revision(current) === revision(snapshot)
        : current.nodes === snapshot.nodes && current.edges === snapshot.edges
          && current.workflowName === snapshot.workflowName);
      if (!unchanged) {
        // It was edited meanwhile, but the file is there: without the link the next save would try
        // to create it again and be refused.
        if (!linkedName && !current.savedLibraryName) link({ savedLibraryName: name });
        return false;
      }
      if (useGraphStore.getState().activeHarnessTabId === tabId) {
        useGraphStore.getState().markSaved(name);
      } else {
        link({ savedLibraryName: name, dirty: false });
      }
      return { name, path };
    });
    saveQueue.current = save.then(() => {}, () => {});
    return save;
  };

  const saveFailure = (error: unknown) =>
    typeof error === "string" ? error : error instanceof Error ? error.message
      : locale === "es" ? "No se pudo guardar el flujo de trabajo." : "Could not save the workflow.";

  const handleSaveWorkflow = async (silent = false) => {
    const tabId = activeHarnessTabId;
    try {
      const saved = await saveHarness(tabId);
      if (saved && !silent) {
        setJustSaved(true);
        window.setTimeout(() => setJustSaved(false), 1600);
      }
    } catch (error) {
      setBanner(saveFailure(error));
    }
  };

  const dismissHarnessClose = () => {
    setPendingHarnessClose(null);
    setCloseError(null);
  };

  const finishHarnessClose = async (tabId: string, save: boolean, discard = false) => {
    if (closeInProgress.current) return;
    closeInProgress.current = true;
    setClosingHarnessId(tabId);
    setCloseError(null);
    try {
      if (save && !(await saveHarness(tabId))) {
        throw new Error(locale === "es"
          ? "El flujo de trabajo cambió mientras se guardaba. Vuelve a guardar antes de cerrar."
          : "The workflow changed during saving. Save again before closing.");
      }
      if (getHarnessSnapshot(tabId)?.runStatus === "running" && !(await handleStop(tabId))) {
        throw new Error(locale === "es" ? "No se pudo detener la ejecución." : "Could not stop the run.");
      }
      if (!discard && getHarnessSnapshot(tabId)?.dirty) {
        throw new Error(locale === "es" ? "Hay cambios sin guardar." : "There are unsaved changes.");
      }
      closeHarnessTab(tabId);
      harnessViewports.current.delete(tabId);
      dismissHarnessClose();
    } catch (error) {
      setPendingHarnessClose(tabId);
      setCloseError(saveFailure(error));
    } finally {
      closeInProgress.current = false;
      setClosingHarnessId(null);
    }
  };

  const requestHarnessClose = (tabId: string) => {
    const tab = getHarnessSnapshot(tabId);
    if (!tab || closeInProgress.current) return;
    if (!tab.dirty || (autoSaveHarnesses && tab.savedLibraryName)) {
      void finishHarnessClose(tabId, tab.dirty);
    } else {
      setPendingHarnessClose(tabId);
    }
  };
  return {
    readiness,
    openSetupChecklist,
    harnessNameFrom,
    launcherHandlers,
    handleRun,
    handleStop,
    handleStopAgentFromTopbar,
    handleUnloadModel,
    handleCanvasDrop,
    handlePaneDoubleClick,
    isRunning,
    justSaved,
    setJustSaved,
    getHarnessSnapshot,
    saveHarness,
    saveFailure,
    handleSaveWorkflow,
    dismissHarnessClose,
    finishHarnessClose,
    requestHarnessClose,
  };
}

export type StudioHandlers = ReturnType<typeof useStudioHandlers>;
