/** The model the architect answers with and those that can be chosen. */

import { useEffect, useState } from "react";
import { invoke } from "../../lib/bridge";
import { type CloudProviderConfig, isAuxiliaryModel, type LocalModelFile, type LoorsFlowNode } from "../../types/graph";
import type { ArchitectSkillInfo } from "./useArchitectChatState";

export function useArchitectModels({
  open,
  nodes,
  globalActiveModelPath,
}: {
  open: boolean;
  nodes: LoorsFlowNode[];
  globalActiveModelPath: string;
}) {
  const [localModels, setLocalModels] = useState<LocalModelFile[]>([]);
  const [cloudProviders, setCloudProviders] = useState<CloudProviderConfig[]>([]);
  const [overrideModel, setOverrideModel] = useState("");
  const [skillInfo, setSkillInfo] = useState<ArchitectSkillInfo | null>(null);
  const graphModelNode = nodes.find((n) => n.data.kind === "local_model");
  const graphTaskNode = nodes.find((n) => n.data.kind === "task_input");
  const graphWorkspace = String(graphTaskNode?.data.config.workspace ?? ".");
  const rawGraphModelPath = String(graphModelNode?.data.config.modelPath ?? "").trim();
  const graphModelPath =
    rawGraphModelPath === "models/qwen2.5-coder-7b-instruct-q4_k_m.gguf"
      ? ""
      : rawGraphModelPath;
  const graphContextSize = Number(graphModelNode?.data.config.contextSize ?? 0);
  const firstCloudModel = (() => {
    const p = cloudProviders.find((cp) => cp.enabled && cp.models.length > 0);
    return p ? `cloud::${p.id}::${p.models[0]}` : "";
  })();
  const activeModelPath =
    overrideModel ||
    globalActiveModelPath ||
    graphModelPath ||
    localModels[0]?.path ||
    firstCloudModel ||
    "";

  useEffect(() => {
    if (!open) return;
    const refresh = () => {
      invoke<LocalModelFile[]>("scan_local_models")
        .then((list) => setLocalModels(list.filter((m) => !isAuxiliaryModel(m))))
        .catch(() => {});
      invoke<CloudProviderConfig[]>("get_cloud_providers")
        .then(setCloudProviders)
        .catch(() => setCloudProviders([]));
    };
    refresh();
    invoke<ArchitectSkillInfo>("get_architect_skill_info", {
      workspace: graphWorkspace,
    })
      .then(setSkillInfo)
      .catch(() => {});
    window.addEventListener("loors:models-changed", refresh);
    window.addEventListener("loors:providers-changed", refresh);
    return () => {
      window.removeEventListener("loors:models-changed", refresh);
      window.removeEventListener("loors:providers-changed", refresh);
    };
  }, [open, graphWorkspace]);

  return {
    graphWorkspace,
    activeModelPath,
    graphContextSize,
    localModels,
    cloudProviders,
    setOverrideModel,
    skillInfo,
  };
}
