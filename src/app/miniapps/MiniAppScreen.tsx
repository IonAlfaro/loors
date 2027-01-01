/** Runs a published application in the main workspace. */
import { useState } from "react";
import type { StudioCtx } from "../useStudioState";
import type { MiniApp } from "./model";
import { MiniAppView } from "./MiniAppView";
import type { MiniApps } from "./useMiniApps";
import { openLibraryWorkflow } from "../../lib/openLibraryWorkflow";
import { translator } from "../../translations/translate";
import { invoke } from "../../lib/bridge";

export function MiniAppScreen({ app, ctx, miniapps }: { app: MiniApp; ctx: StudioCtx; miniapps: MiniApps }) {
  const [pending, setPending] = useState(false);
  const workspaceKey = `loors:miniapp-workspace:${app.id}`;
  const [directories, setDirectories] = useState<Record<string, string>>(() => {
    try {
      const saved = localStorage.getItem(workspaceKey);
      if (!saved) return {};
      if (saved.startsWith("{")) return JSON.parse(saved) as Record<string, string>;
      const input = app.design.widgets.find((widget) => widget.kind === "directory" && widget.input)?.input
        ?? app.design.inputs[0]?.id;
      return input ? { [input]: saved } : {};
    } catch { return {}; }
  });
  const [folderError, setFolderError] = useState("");
  const chooseWorkspace = async (input: string) => {
    try {
      const selected = await invoke<string | null>("pick_folder", { initialDir: directories[input] || null });
      if (!selected) return;
      const next = { ...directories, [input]: selected };
      localStorage.setItem(workspaceKey, JSON.stringify(next));
      setDirectories(next);
      setFolderError("");
    } catch (error) {
      setFolderError(error instanceof Error ? error.message : String(error));
    }
  };
  const edit = async () => {
    await openLibraryWorkflow({ name: app.workflowName, path: app.workflowPath }, translator(ctx.locale));
    ctx.setAppMode("harness");
    miniapps.setActive(null);
    miniapps.openDesigner();
  };
  const hide = async () => {
    await miniapps.save({ ...app, hidden: true });
    miniapps.setActive(null);
  };
  return <MiniAppView app={app} locale={ctx.locale} onEdit={edit} onHide={hide} busy={pending || ctx.runStatus === "running"}
    workspace={Object.values(directories)[0] || String(ctx.nodes.find((node) => node.data.kind === "task_input")?.data.config.workspace || "")}
    directories={directories} chooseDirectory={(input) => void chooseWorkspace(input)} folderError={folderError}
    send={async (id, payload) => {
      if (pending || ctx.runStatus === "running") return false;
      if (app.design.widgets.some((widget) => widget.kind === "directory" && widget.input === id
        && widget.directoryRequired !== false && !directories[id])) {
        setFolderError(translator(ctx.locale)("Choose a directory to continue."));
        return false;
      }
      const input = app.design.inputs.find((entry) => entry.id === id);
      if (!input) return false;
      setPending(true);
      try {
        return (await ctx.handleRun(input.nodeId, true, undefined, payload, directories[id] || undefined)) === true;
      } finally {
        setPending(false);
      }
    }} />;
}
