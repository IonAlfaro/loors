/** Owns a workflow's draft, generation and publication lifecycle. */

import { useEffect, useRef, useState } from "react";
import { invoke } from "../../lib/bridge";
import { useGraphStore } from "../../store/useGraphStore";
import { translator } from "../../translations/translate";
import type { StudioCtx } from "../useStudioState";
import { clearInterfaceDraft, draftStorageKey, readInterfaceDraft, storeInterfaceDraft } from "./interfaceDraft";
import { newInterfaceId, newWidget } from "./interfaceCatalog";
import { emptyDesign, outputBinding, parseDesignProposal, validDesign, type MiniApp, type MiniAppDesign, type MiniAppWidget, type WidgetKind } from "./model";
import { addWorkflowPort, connectWidget } from "./portBindings";
import type { AppIconName } from "./appIcons";
import { placeWidget, type DropSide } from "./widgetPlacement";
import { nextCanvasBounds, withCanvasBounds } from "./canvasBounds";
import { writingWorkshopDesign } from "./writingWorkshopDesign";
import { cvStudioDesign } from "./cvStudioDesign";

export function useInterfaceDesign(ctx: StudioCtx, existing: MiniApp | undefined, nodeId: string | undefined, onSave: (app: MiniApp) => Promise<void>, visible: boolean) {
  const L = translator(ctx.locale);
  const key = draftStorageKey(ctx.activeHarnessTabId, ctx.savedLibraryName);
  const tabKey = draftStorageKey(ctx.activeHarnessTabId, null);
  const [restored] = useState(() => readInterfaceDraft(key, existing?.id) ?? (key !== tabKey ? readInterfaceDraft(tabKey, existing?.id) : null));
  const [id] = useState(() => existing?.id ?? restored?.id ?? newInterfaceId());
  const [baseline, setBaseline] = useState(() => {
    const preset = existing ? undefined : writingWorkshopDesign(ctx.nodes, ctx.locale) ?? cvStudioDesign(ctx.nodes, ctx.locale);
    return {
      name: existing?.name ?? (preset && ctx.nodes.some((node) => node.id === "cvWriter")
        ? ctx.locale === "es" ? "Estudio de CV" : "CV Studio"
        : preset ? ctx.locale === "es" ? "Taller de escritura" : "Writing workshop" : ctx.workflowName),
      design: existing?.design ?? preset ?? emptyDesign,
    };
  });
  const [name, setName] = useState(restored?.name ?? baseline.name);
  const [design, updateDesign] = useState<MiniAppDesign>(restored?.design ?? baseline.design);
  const currentDesign = useRef(design);
  const history = useRef<{ past: MiniAppDesign[]; future: MiniAppDesign[] }>({ past: [], future: [] });
  const setDesign = (update: MiniAppDesign | ((current: MiniAppDesign) => MiniAppDesign)) => {
    const current = currentDesign.current;
    const next = typeof update === "function" ? update(current) : update;
    if (next === current) return;
    history.current.past.push(current);
    history.current.past = history.current.past.slice(-100);
    history.current.future = [];
    currentDesign.current = next;
    updateDesign(next);
  };
  useEffect(() => {
    if (!visible) return;
    const handleHistory = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey) || event.altKey || event.isComposing) return;
      if (event.target instanceof HTMLElement && event.target.closest("input, textarea, select, [contenteditable]")) return;
      const key = event.key.toLowerCase();
      if (key !== "z" && key !== "y") return;
      const redo = key === "y" || event.shiftKey;
      const from = redo ? history.current.future : history.current.past;
      const next = from.pop();
      event.preventDefault();
      event.stopPropagation();
      if (!next) return;
      (redo ? history.current.past : history.current.future).push(currentDesign.current);
      currentDesign.current = next;
      updateDesign(next);
    };
    window.addEventListener("keydown", handleHistory, true);
    return () => window.removeEventListener("keydown", handleHistory, true);
  }, [visible]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [generating, setGenerating] = useState(false);
  const [description, setDescription] = useState("");
  const [error, setError] = useState("");
  const [storageOk, setStorageOk] = useState(true);
  const working = busy || generating;
  const modified = name !== baseline.name || design !== baseline.design;
  const selected = design.widgets.find((widget) => widget.id === selectedId) ?? design.widgets[0];
  const entries = ctx.nodes.filter(({ data }) => data.kind === "task_input" || data.kind === "trigger");
  const exits = ctx.nodes.filter(({ data }) => data.kind === "output");
  const complete = validDesign(design, ctx.nodes) && name.trim().length > 0;

  useEffect(() => {
    if (nodeId) setDesign((current) => addWorkflowPort(current, ctx.nodes.find(({ id }) => id === nodeId), ctx.edges));
  }, [ctx.edges, ctx.nodes, nodeId]);

  useEffect(() => {
    if (modified) {
      const stored = storeInterfaceDraft(key, { id, name, design });
      if (stored && key !== tabKey) clearInterfaceDraft(tabKey, id);
      setStorageOk(stored);
    } else {
      clearInterfaceDraft(key, id);
      if (key !== tabKey) clearInterfaceDraft(tabKey, id);
    }
  }, [design, id, key, modified, name, tabKey]);

  const draft: MiniApp = {
    id, name: name.trim(), workflowName: existing?.workflowName ?? "", workflowPath: existing?.workflowPath ?? "", design,
  };
  const replace = <K extends keyof Omit<MiniAppDesign, "version">>(key: K, rows: MiniAppDesign[K]) =>
    setDesign((current) => ({ ...current, [key]: rows }));
  const patch = (widgetId: string, change: Partial<MiniAppWidget>) => setDesign((current) => ({
    ...current, widgets: current.widgets.map((widget) => {
      const pair = current.widgets.find((item) => item.id === widgetId)?.pair;
      if (widget.id === widgetId) return { ...widget, ...change, ...((change.wide !== undefined || "placement" in change) && { bounds: undefined }), ...(change.wide && { pair: undefined }) };
      return change.wide && pair && widget.pair === pair ? { ...widget, pair: undefined } : widget;
    }),
  }));
  const add = (kind: WidgetKind) => {
    if (working || design.widgets.length >= 24) return;
    const widget = newWidget(kind, L);
    setDesign((current) => {
      const positioned = withCanvasBounds(current.widgets);
      return { ...current, widgets: [...positioned, { ...widget, bounds: nextCanvasBounds(kind, positioned) }] };
    });
    setSelectedId(widget.id);
  };
  const move = (id: string, targetId: string) => {
    const index = design.widgets.findIndex((widget) => widget.id === id);
    const target = design.widgets.findIndex((widget) => widget.id === targetId);
    if (working || index < 0 || target < 0 || index === target) return;
    replace("widgets", placeWidget(design.widgets, id, targetId, index < target ? "after" : "before"));
    setSelectedId(id);
  };
  const place = (id: string, targetId: string, side: DropSide) => {
    if (working) return;
    setDesign((current) => ({ ...current, widgets: placeWidget(current.widgets, id, targetId, side) }));
    setSelectedId(id);
  };
  const setBounds = (bounds: Record<string, NonNullable<MiniAppWidget["bounds"]>>) => {
    if (working) return;
    setDesign((current) => ({ ...current, widgets: current.widgets.map((widget) =>
      bounds[widget.id] ? { ...widget, bounds: bounds[widget.id] } : widget) }));
  };
  const connect = (widget: MiniAppWidget, direction: "input" | "output", value: string) => (
    setDesign((current) => connectWidget(current, widget, direction, value, ctx.nodes, ctx.edges))
  );
  const addPort = (node: (typeof entries)[number] | undefined) => setDesign((current) => addWorkflowPort(current, node, ctx.edges));

  const generate = async (modelPath: string, reasoningEffort: import("../../types/graph").ReasoningEffort) => {
    if (working || !modelPath || !description.trim()) return false;
    setGenerating(true);
    setError("");
    try {
      const nodeInfo = ({ id, data }: (typeof entries)[number]) => ({ id, title: data.title, kind: data.kind });
      const response = await invoke<unknown>("generate_miniapp_design", {
        backend: ctx.selectedBackend, modelPath, reasoningEffort,
        context: { description: description.trim(), current: { name, design }, entries: entries.map(nodeInfo), exits: exits.map(nodeInfo) },
      });
      const proposal = parseDesignProposal(response);
      if (!proposal) throw new Error(L("The model returned an invalid interface design."));
      if (proposal.name) setName(proposal.name);
      setDesign({ ...proposal.design, icon: design.icon });
      setSelectedId(null);
      return true;
    } catch (problem) {
      setError(problem instanceof Error ? problem.message : String(problem));
      return false;
    } finally {
      setGenerating(false);
    }
  };

  const publish = async () => {
    if (!complete || working) return;
    setBusy(true);
    setError("");
    try {
      const state = useGraphStore.getState();
      if (state.activeHarnessTabId !== ctx.activeHarnessTabId || !validDesign(design, state.nodes)) {
        throw new Error(L("The workflow changed. Review the interface connections."));
      }
      const outputs = new Map(design.outputs.map((output) => [output.nodeId, output]));
      for (const node of state.nodes) {
        if (node.data.kind !== "output") continue;
        const output = outputs.get(node.id);
        const current = node.data.config.miniAppOutput as { appId?: string } | null | undefined;
        if (output) state.updateNodeConfig(node.id, { miniAppOutput: outputBinding(id, output) });
        else if (current?.appId === id) state.updateNodeConfig(node.id, { miniAppOutput: null });
      }
      const workflow = await ctx.saveHarness(ctx.activeHarnessTabId);
      if (!workflow) throw new Error(L("The workflow changed. Review the interface connections."));
      await onSave({ ...draft, workflowName: workflow.name, workflowPath: workflow.path });
      clearInterfaceDraft(key, id);
      clearInterfaceDraft(tabKey, id);
      clearInterfaceDraft(draftStorageKey(ctx.activeHarnessTabId, workflow.name), id);
      setName(draft.name);
      setBaseline({ name: draft.name, design });
      ctx.setBanner(L("Miniapp published."));
    } catch (problem) {
      setError(problem instanceof Error ? problem.message : String(problem));
    } finally {
      setBusy(false);
    }
  };

  return {
    draft, design, selected, setSelectedId, name, setName, description, setDescription,
    modified, storageOk, working, busy, generating, error, complete, entries, exits,
    replace, patch, add, move, place, setBounds, connect, addPort, generate, publish,
    setIcon: (icon: AppIconName) => setDesign((current) => ({ ...current, icon })),
  };
}
