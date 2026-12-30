/** The files of the project and those the person attaches or pins. */

import { useEffect } from "react";
import { invoke } from "../../../lib/bridge";
import { type SkillSummary } from "../../../types/graph";
import { useCloseOnOutsideClick } from "../../../lib/useCloseOnOutsideClick";
import type { AgentWorkspaceCore } from "./workspaceCore";
import type { AgentWorkspaceSessions } from "./workspaceSessions";

/** Loors's own folders inside a project: .work holds a workflow's scratch runs, .loors its state. */
const LOORS_PROJECT_FOLDERS = new Set([".work", ".loors"]);

/**
 * Files that should not be offered for browsing or pinning: Loors's own folders and real `.env`
 * files, whose secrets must not end up in a model's context by one stray click. `.env.example`-style
 * templates stay. Other hidden files and folders are shown, so nothing left in a project is invisible.
 */
function isHiddenProjectFile(rel: string): boolean {
  const parts = rel.split(/[\\/]/);
  if (parts.slice(0, -1).some((part) => LOORS_PROJECT_FOLDERS.has(part))) return true;
  const name = parts[parts.length - 1] ?? "";
  return /^\.env(\..+)?$/i.test(name) && !/\.(example|sample|template)$/i.test(name);
}

export function useAgentFiles(prev: AgentWorkspaceCore & Pick<AgentWorkspaceSessions, "persistSession">) {
  const {
    rightPanelOpen,
    setPendingAttachments,
    attachMenuOpen,
    setAttachMenuOpen,
    setStagingBySession,
    setSkills,
    session,
    setError,
    pinQuery,
    setPinQuery,
    setPinResults,
    rightPanelTab,
    setWorkspaceFiles,
    setFileScanState,
    fileScanRevision,
    fileFilter,
    setSelectedPreviewFile,
    setSelectedPreviewContent,
    pinRequestId,
    attachMenuRef,
    activeSessionIdRef,
    sessionRef,
    drafts,
    deletedSessions,
    persistSession,
  } = prev;
  useEffect(() => {
    const workspace = session.workspace;
    let cancelled = false;
    setSkills([]);
    setWorkspaceFiles([]);
    invoke<SkillSummary[]>("list_skills", { workspace: workspace || "." })
      .then(items => { if (!cancelled && sessionRef.current.workspace === workspace) setSkills(items.filter(item => item.name !== "architect-loors")); })
      .catch(() => {});
    setSelectedPreviewFile(null);
    setSelectedPreviewContent("");
    return () => { cancelled = true; };
  }, [session.workspace, sessionRef, setSelectedPreviewContent, setSelectedPreviewFile, setSkills, setWorkspaceFiles]);

  // Scan only while the Files pane is visible: switching to Diff or Browser
  // must not walk the whole project. Typing in the filter is debounced, and
  // flipping back to Files within a few seconds reuses the last listing.
  const filesPaneVisible = rightPanelOpen && rightPanelTab === "files";
  useEffect(() => {
    const workspace = session.workspace;
    if (!workspace || workspace === ".") {
      setWorkspaceFiles([]);
      return;
    }
    if (!filesPaneVisible) return;
    setFileScanState("loading");
    let cancelled = false;
    const timer = window.setTimeout(() => {
      invoke<string[]>("find_workspace_files", { workspace, query: fileFilter })
        .then(files => {
          if (cancelled || sessionRef.current.workspace !== workspace) return;
          setWorkspaceFiles(files.filter((file) => !isHiddenProjectFile(file)));
          setFileScanState("ready");
        })
        .catch(() => {
          if (!cancelled && sessionRef.current.workspace === workspace) {
            setWorkspaceFiles([]);
            setFileScanState("error");
          }
        });
    }, fileFilter ? 180 : 0);
    return () => { cancelled = true; window.clearTimeout(timer); };
  }, [session.workspace, fileFilter, filesPaneVisible, fileScanRevision, sessionRef, setFileScanState, setWorkspaceFiles]);

  const appendAttachments = (id: string, paths: string[]) => {
    if (!paths.length || deletedSessions.current.has(id)) return;
    if (activeSessionIdRef.current === id) {
      setPendingAttachments(prev => [...new Set([...prev, ...paths])]);
    } else {
      const draft = drafts.current.get(id) ?? { text: "", attachments: [] };
      drafts.current.set(id, { ...draft, attachments: [...new Set([...draft.attachments, ...paths])] });
    }
  };
  const handlePickAttachFiles = async () => {
    const id = activeSessionIdRef.current;
    try {
      const picked = await invoke<string[]>("pick_files", {
        initialDir: session.workspace && session.workspace !== "." ? session.workspace : null,
      });
      if (picked) appendAttachments(id, picked);
    } catch (err) {
      if (activeSessionIdRef.current === id) setError(String(err));
    }
  };

  const stageExternalFiles = async (fileList: FileList | File[]) => {
    const files = Array.from(fileList);
    if (files.length === 0) return;
    const id = activeSessionIdRef.current;
    setStagingBySession(prev => ({ ...prev, [id]: (prev[id] ?? 0) + 1 }));
    try {
      const added: string[] = [];
      for (const f of files) {
        const nativePath = (f as File & { path?: string }).path;
        if (nativePath && nativePath.trim()) {
          added.push(nativePath);
        } else {
          const buf = await f.arrayBuffer();
          const stagedPath = await invoke<string>("stage_uploaded_file", {
            name: f.name || "adjunto.png",
            bytes: Array.from(new Uint8Array(buf)),
          });
          added.push(stagedPath);
        }
      }
      appendAttachments(id, added);
    } catch (err) {
      if (activeSessionIdRef.current === id) setError(String(err));
    } finally {
      setStagingBySession(prev => {
        const next = { ...prev };
        if ((next[id] ?? 0) <= 1) delete next[id];
        else next[id]--;
        return next;
      });
    }
  };

  const handleSearchPin = async (q: string) => {
    setPinQuery(q);
    const request = ++pinRequestId.current;
    const current = () => request === pinRequestId.current;
    // A chat with no project has no files of its own. The engine reads "." as the app's current
    // folder (src-tauri in development), which is somebody else's project, so do not ask it.
    if (!session.workspace || session.workspace === ".") {
      setPinResults([]);
      return;
    }
    try {
      const matches = await invoke<string[]>("find_workspace_files", {
        workspace: session.workspace,
        query: q,
      });
      if (current()) setPinResults(matches.filter((file) => !isHiddenProjectFile(file)).slice(0, 12));
    } catch {
      if (current()) setPinResults([]);
    }
  };

  const togglePinFile = (rel: string) => {
    const exists = session.pinnedFiles.includes(rel);
    const nextPinned = exists
      ? session.pinnedFiles.filter((p) => p !== rel)
      : [...session.pinnedFiles, rel];
    void persistSession({ ...session, pinnedFiles: nextPinned });
    setPinQuery("");
    setPinResults([]);
  };

  useEffect(() => {
    if (attachMenuOpen) void handleSearchPin(pinQuery);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- searches once when the menu opens; typing runs its own search
  }, [attachMenuOpen]);
  useCloseOnOutsideClick(attachMenuOpen, attachMenuRef, setAttachMenuOpen);

  return {
    handlePickAttachFiles,
    stageExternalFiles,
    handleSearchPin,
    togglePinFile,
  };
}

export type AgentWorkspaceFiles = ReturnType<typeof useAgentFiles>;
