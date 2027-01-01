/** The projects and saved conversations of the sidebar. */

import { type Dispatch, type SetStateAction, useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "../../../lib/bridge";
import type { AgentSessionSummary } from "../../../types/graph";
import { loadStoredProjects, normWs, saveStoredProjects } from "../agentHelpers";

export function useProjectList({ setError }: { setError: Dispatch<SetStateAction<string | null>> }) {
  const [projects, setProjects] = useState<string[]>(() => loadStoredProjects());
  const [collapsedProjects, setCollapsedProjects] = useState<Record<string, boolean>>({});
  const [sessions, setSessions] = useState<AgentSessionSummary[]>([]);
  const sessionRefresh = useRef(0);
  const [hiddenProjects] = useState(() => new Set(loadStoredProjects("loors_hidden_agent_projects")));
  const registerProject = useCallback((wsPath: string, reopen = false) => {
    const trimmed = wsPath.trim();
    if (!trimmed || trimmed === ".") return;
    const key = normWs(trimmed);
    if (hiddenProjects.has(key)) {
      if (!reopen) return;
      hiddenProjects.delete(key);
      saveStoredProjects([...hiddenProjects], "loors_hidden_agent_projects");
    }
    setProjects((prev) => {
      if (prev.some((p) => normWs(p) === key)) return prev;
      const next = [...prev, trimmed];
      saveStoredProjects(next);
      return next;
    });
  }, [hiddenProjects]);

  const refreshSessions = useCallback(() => {
    const request = ++sessionRefresh.current;
    invoke<AgentSessionSummary[]>("list_agent_sessions")
      .then((list) => {
        if (request !== sessionRefresh.current) return;
        setSessions(list);
        for (const s of list) {
          if (s.workspace && s.workspace.trim() !== "" && s.workspace.trim() !== ".") {
            registerProject(s.workspace);
          }
        }
      })
      .catch((err) => {
        if (request === sessionRefresh.current) setError(String(err));
      });
  }, [registerProject, setError]);

  // Settings can import conversations while this view stays mounted.
  useEffect(() => {
    window.addEventListener("loors:sessions-changed", refreshSessions);
    return () => window.removeEventListener("loors:sessions-changed", refreshSessions);
  }, [refreshSessions]);

  return {
    sessionRefresh,
    projects,
    setProjects,
    collapsedProjects,
    setCollapsedProjects,
    sessions,
    setSessions,
    hiddenProjects,
    registerProject,
    refreshSessions,
  };
}
