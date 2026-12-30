/** The right panel of the agent: files, preview, changes and browser. */

import { type RefObject, useRef, useState } from "react";
import { invoke } from "../../../lib/bridge";
import type { AgentSession } from "../../../types/graph";

export function useWorkspacePanel({
  rightPanelWidth,
  diffPanelWidth,
  browserPanelWidth,
  activeSessionIdRef,
  sessionRef,
}: {
  rightPanelWidth: number;
  diffPanelWidth: number;
  browserPanelWidth: number;
  activeSessionIdRef: RefObject<string>;
  sessionRef: RefObject<AgentSession>;
}) {
  const [pinQuery, setPinQuery] = useState("");
  const [pinResults, setPinResults] = useState<string[]>([]);
  const [rightPanelTab, setRightPanelTab] = useState<"files" | "diff" | "browser" | "terminals">("files");
  const browserPanel = rightPanelTab === "browser";
  const diffPanel = rightPanelTab === "diff";
  const activePanelWidth = browserPanel ? browserPanelWidth : diffPanel ? diffPanelWidth : rightPanelWidth;
  const [workspaceFiles, setWorkspaceFiles] = useState<string[]>([]);
  const [fileScanState, setFileScanState] = useState<"loading" | "ready" | "error">("loading");
  const [fileScanRevision, setFileScanRevision] = useState(0);
  const [fileFilter, setFileFilter] = useState("");
  const [selectedPreviewFile, setSelectedPreviewFile] = useState<string | null>(null);
  const [selectedPreviewContent, setSelectedPreviewContent] = useState<string>("");
  const [gitDiffText, setGitDiffText] = useState("");
  const diffRequestId = useRef(0);
  const previewRequestId = useRef(0);
  const pinRequestId = useRef(0);
  const refreshWorkspaceDiff = async (id: string, workspace: string) => {
    const request = ++diffRequestId.current;
    const current = () => request === diffRequestId.current && activeSessionIdRef.current === id && sessionRef.current.workspace === workspace;
    try {
      const diff = await invoke<string>("get_workspace_diff", { workspace: workspace || "." });
      if (current()) setGitDiffText(diff);
    } catch (err) {
      if (current()) setGitDiffText(`Error: ${(err instanceof Error ? err.message : String(err)).replace(/^Error:\s*/, "")}`);
    }
  };

  return {
    diffRequestId,
    previewRequestId,
    pinRequestId,
    setPinResults,
    setGitDiffText,
    setSelectedPreviewFile,
    setSelectedPreviewContent,
    pinQuery,
    setPinQuery,
    pinResults,
    rightPanelTab,
    setRightPanelTab,
    browserPanel,
    diffPanel,
    activePanelWidth,
    workspaceFiles,
    setWorkspaceFiles,
    fileScanState,
    setFileScanState,
    fileScanRevision,
    setFileScanRevision,
    fileFilter,
    setFileFilter,
    selectedPreviewFile,
    selectedPreviewContent,
    gitDiffText,
    refreshWorkspaceDiff,
  };
}
