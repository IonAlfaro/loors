/** The models a conversation can use, and the one it is using. */

import { useCallback, useEffect, useMemo } from "react";
import { invoke } from "../../../lib/bridge";
import { isAuxiliaryModel, isCloudModelPath, parseGgufMetadata, type LocalModelFile, type ModelTuningProfile } from "../../../types/graph";
import { useAgentModelGroups } from "../../useAgentModelGroups";
import { useCloseOnOutsideClick } from "../../../lib/useCloseOnOutsideClick";
import type { AgentWorkspaceCore } from "./workspaceCore";

export function useAgentModels(prev: AgentWorkspaceCore) {
  const {
    activeModelPath,
    defaultHarnessModel,
    localModels,
    setLocalModels,
    localModelsScanned,
    setLocalModelsScanned,
    modelPickerOpen,
    setModelPickerOpen,
    modelPickerQuery,
    session,
    setSession,
    runningTurns,
    setContextProfile,
    modelPickerRef,
  } = prev;
  const refreshLocalModels = useCallback(() => {
    invoke<LocalModelFile[]>("scan_local_models")
      .then((list) => {
        const mainModels = list.filter(
          (m) => !isAuxiliaryModel(m)
        );
        setLocalModels(mainModels);
        setLocalModelsScanned(true);
        setSession((prev) => {
          // A global loaded model is only a default for an unconfigured chat.
          if (prev.modelPath || runningTurns.current.has(prev.id)) return prev;
          if (activeModelPath && isCloudModelPath(activeModelPath)) {
            return { ...prev, modelPath: activeModelPath };
          }
          if (
            activeModelPath &&
            mainModels.some((m) => m.path === activeModelPath)
          ) {
            return { ...prev, modelPath: activeModelPath };
          }
          const preferred =
            mainModels.find((m) => m.path === defaultHarnessModel)?.path ??
            mainModels[0]?.path ??
            prev.modelPath;
          return { ...prev, modelPath: preferred };
        });
      })
      .catch(() => {});
  }, [activeModelPath, defaultHarnessModel, runningTurns, setLocalModels, setLocalModelsScanned, setSession]);

  useEffect(() => {
    const modelPath = session.modelPath;
    if (!modelPath) return;
    let current = true;
    invoke<ModelTuningProfile>("get_model_profile", { modelPath, agentMode: true })
      .then((profile) => {
        if (current) setContextProfile({ modelPath, profile });
      })
      .catch(() => {});

    const onProfileUpdated = (ev: Event) => {
      const detail = (
        ev as CustomEvent<{ modelPath?: string; profile?: ModelTuningProfile }>
      ).detail;
      if (detail?.profile && detail.modelPath === modelPath) {
        current = false;
        setContextProfile({ modelPath, profile: detail.profile });
      }
    };
    window.addEventListener("loors:model-profile-updated", onProfileUpdated);
    return () => {
      current = false;
      window.removeEventListener("loors:model-profile-updated", onProfileUpdated);
    };
  }, [session.modelPath, setContextProfile]);

  useEffect(() => {
    if (modelPickerOpen) refreshLocalModels();
  }, [modelPickerOpen, refreshLocalModels]);
  useCloseOnOutsideClick(modelPickerOpen, modelPickerRef, setModelPickerOpen);

  const activeLocalFile = useMemo(
    () => localModels.find((m) => m.path === session.modelPath) ?? null,
    [localModels, session.modelPath]
  );

  // A saved local model whose file no longer exists is not an active model.
  const activeModelMissing = Boolean(
    session.modelPath && !isCloudModelPath(session.modelPath) && localModelsScanned && !activeLocalFile
  );
  const activeModelMeta = useMemo(
    () =>
      session.modelPath && !activeModelMissing
        ? parseGgufMetadata(
            session.modelPath,
            activeLocalFile ? activeLocalFile.size_mb * 1024 * 1024 : undefined,
            activeLocalFile?.architecture
          )
        : null,
    [session.modelPath, activeLocalFile, activeModelMissing]
  );

  const groupedPickerModels = useAgentModelGroups(localModels, modelPickerQuery);

  return {
    refreshLocalModels,
    activeModelMeta,
    groupedPickerModels,
  };
}

export type AgentWorkspaceModels = ReturnType<typeof useAgentModels>;
