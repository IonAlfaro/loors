/** Passes what the backend tells (downloads, runs, model loading) to the store. */

import { useEffect } from "react";
import { ignoreFailure, invoke, listen } from "../../lib/bridge";
import { snapshotActiveTab } from "../../store/harnessRunState";
import { resyncRuns } from "../../store/runResync";
import { type GraphStoreState, useGraphStore } from "../../store/useGraphStore";
import type { EngineEvent, ModelLoadProgressEvent } from "../../types/graph";

export function useBackendEvents({
  setModelLoadProgress,
  upsertModelDownload,
  applyEngineEvent,
}: {
  setModelLoadProgress: GraphStoreState["setModelLoadProgress"];
  upsertModelDownload: GraphStoreState["upsertModelDownload"];
  applyEngineEvent: GraphStoreState["applyEngineEvent"];
}) {
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    invoke<import("../../types/graph").ModelDownloadEvent[]>("list_active_model_downloads")
      .then((list) => {
        if (cancelled || !Array.isArray(list)) return;
        for (const ev of list) {
          upsertModelDownload(ev);
        }
        return useGraphStore.getState().restoreModelDownloads();
      })
      .catch(() => {});

    listen<import("../../types/graph").ModelDownloadEvent>("loors://model-download", (ev) => {
      if (cancelled) return;
      upsertModelDownload(ev.payload);
      if (ev.payload.stage === "done") {
        window.dispatchEvent(new CustomEvent("loors:models-changed"));
      }
    })
      .then((fn) => {
        if (cancelled) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, [upsertModelDownload]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    listen<EngineEvent>("loors://engine-event", (event) => {
      if (!cancelled) applyEngineEvent(event.payload);
    })
      .then((fn) => {
        if (cancelled) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {
        // Running outside Tauri (plain Vite browser preview)
      });

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, [applyEngineEvent]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    let again: number | undefined;
    const resync = () => {
      const tabs = () => {
        const state = useGraphStore.getState();
        return state.harnessTabs.map((tab) => tab.id === state.activeHarnessTabId ? snapshotActiveTab(state) : tab);
      };
      void resyncRuns(tabs, invoke, applyEngineEvent).catch(ignoreFailure("checking the runs after a reconnection"));
    };
    listen("loors://events-missed", () => {
      if (cancelled) return;
      resync();
      // The history is written a moment after the event: a run that has just ended may still say "running".
      window.clearTimeout(again);
      again = window.setTimeout(resync, 5000);
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      window.clearTimeout(again);
      unlisten?.();
    };
  }, [applyEngineEvent]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    let clearTimer: ReturnType<typeof setTimeout> | undefined;
    listen<ModelLoadProgressEvent>("loors://model-load-progress", (event) => {
      if (cancelled) return;
      if (clearTimer) clearTimeout(clearTimer);
      const p = event.payload;
      if (p.stage === "ready" || p.stage === "unloaded") {
        setModelLoadProgress(p);
        clearTimer = setTimeout(() => {
          if (!cancelled) setModelLoadProgress(null);
        }, 1400);
      } else if (p.stage === "crashed") {
        applyEngineEvent({ type: "model_state", loaded: false, model_name: null, context_size: null });
        setModelLoadProgress(null);
      } else if (p.stage === "error" || p.stage === "cancelled") {
        setModelLoadProgress(null);
      } else {
        setModelLoadProgress(p);
      }
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(ignoreFailure("event listener (studio)"));

    return () => {
      cancelled = true;
      if (clearTimer) clearTimeout(clearTimer);
      if (unlisten) unlisten();
    };
  }, [setModelLoadProgress, applyEngineEvent]);
}
