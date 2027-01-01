/** Runs the open workflow, or arms its trigger, after the checks a run needs. */

import { invoke } from "../../lib/bridge";
import { useGraphStore } from "../../store/useGraphStore";
import { tr } from "../../translations/translate.ts";
import { type LoorsFlowNode, type LoorsWorkflowFile, parseCloudModelPath, remoteCloudModelsInNodes, validateGraphBeforeRun } from "../../types/graph";
import type { StudioCore } from "./studioCore";

/** Starts listening for the event that fires the workflow, instead of running it now. */
async function armTrigger(
  trigNode: LoorsFlowNode,
  graph: LoorsWorkflowFile,
  { locale, selectedBackend, setTriggerArmed, setConsoleOpen, setBanner }: StudioCore,
) {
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
    setBanner(tr(locale, "Telegram bot is listening. Send your bot a message to trigger the workflow."));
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
    setBanner(tr(locale, "Cron trigger active ({cronExpr} UTC). The workflow will fire automatically on schedule.", { cronExpr }));
    return;
  }
  if (tType === "email") {
    await invoke("start_email_trigger", {
      graph,
      backend: selectedBackend,
    });
    setTriggerArmed(true);
    setConsoleOpen(true);
    setBanner(tr(locale, "Email trigger active and listening for incoming emails."));
    return;
  }
  if (tType === "slack") {
    await invoke("start_slack_trigger", { graph, backend: selectedBackend });
    setTriggerArmed(true);
    setConsoleOpen(true);
    setBanner(tr(locale, "Slack trigger active and listening for messages."));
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
    setBanner(tr(locale, "Trigger active: it will run every {mins} min.", { mins }));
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
    setBanner(tr(locale, "Webhook active on port {port}.", { port }));
  }
}

export function useRunWorkflow({ prev }: { prev: StudioCore }) {
  const {
    setBanner,
    exportWorkflow,
    locale,
    updateNodeConfig,
    setSelectedNodeId,
    setRightPanelOpen,
    setRightPanelTab,
    selectedBackend,
    prepareRun,
    activeHarnessTabId,
    applyEngineEvent,
  } = prev;
  const handleRun = async (
    startNodeId?: string,
    testOnly = false,
    onlyStep?: Record<string, string>,
    interfacePayload?: string,
    interfaceWorkspace?: string,
  ) => {
    if (!useGraphStore.getState().activeHarnessTabId) return;
    // The buttons are off meanwhile; a shortcut or a double click still gets here.
    const alreadyRunning = () => useGraphStore.getState().runStatus === "running";
    if (alreadyRunning()) return;
    setBanner(null);

    // No need to stop the agent: on the same model they share the local runtime, and a harness
    // that needs another local model waits for its turn (shown under the memory icon).

    let graph = exportWorkflow();
    if (interfacePayload !== undefined) {
      const entry = graph.nodes.find(({ id }) => id === startNodeId);
      if (!entry || !["task_input", "trigger"].includes(entry.data.kind)) {
        setBanner(tr(locale, "The workflow entry for this action is missing."));
        return;
      }
      const key = entry.data.kind === "trigger" ? "payloadTemplate" : "prompt";
      const prefix = String(entry.data.config[key] ?? "");
      const value = [prefix, interfacePayload].filter(Boolean).join("\n\n");
      graph = {
        ...graph,
        nodes: graph.nodes.map((node) => node !== entry ? node : {
          ...node,
          data: { ...node.data, config: { ...node.data.config, [key]: value, prompt: value } },
        }),
      };
    }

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
          tr(locale, "This workflow came from outside Loors and uses cloud models:\n{list}\n\nRunning it sends its prompts and the workspace content it processes to these providers, and spends credit on your API keys.\n\nRun it?", { list })
        );
        if (!proceed) return;
      }
      useGraphStore.getState().acknowledgeCloudReview(reviewTabId);
    }

    // Prevent accidentally running on "." (loors/src-tauri) — prompt user to pick a real project folder first
    const ti = graph.nodes.find((n) => n.data.kind === "task_input"
      && (interfacePayload === undefined || n.id === startNodeId));
    if (ti && interfaceWorkspace?.trim()) {
      graph = {
        ...graph,
        nodes: graph.nodes.map((node) => node.id === ti.id
          ? { ...node, data: { ...node.data, config: { ...node.data.config, workspace: interfaceWorkspace } } }
          : node),
      };
    }
    const ws = String(interfaceWorkspace || ti?.data.config.workspace || "").trim();
    if (ti && (ws === "" || ws === ".")) {
      try {
        const picked = await invoke<string | null>("pick_folder", { initialDir: null });
        if (!picked) {
          setBanner(tr(locale, "Choose a project folder before running."));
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
        await armTrigger(trigNode, graph, prev);
        return;
      }

      if (alreadyRunning() || useGraphStore.getState().activeHarnessTabId !== activeHarnessTabId) return;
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
        ...(interfacePayload !== undefined ? { freshStart: true } : {}),
      }));
      return true;
    } catch (err) {
      const reason = typeof err === "string" ? err : null;
      setBanner(reason ?? tr(locale, "Run Loors with Tauri (`npm run tauri dev`) to start the Rust engine."));
      applyEngineEvent({
        type: "run_finished",
        tabId: activeHarnessTabId,
        run_id: "local",
        outcome: "failed",
        total_iterations: 0,
        summary: reason ?? tr(locale, "The Tauri backend is not available in browser mode."),
      });
    }
  };

  return { handleRun };
}
