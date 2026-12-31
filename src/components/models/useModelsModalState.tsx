/** State and actions of the model library, shared by its tabs. */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "../../lib/bridge";
import { useGraphStore } from "../../store/useGraphStore";
import { useI18n } from "../../i18n";
import {
  isAuxiliaryModel,
  parseGgufMetadata,
  type LocalModelFile,
} from "../../types/graph";
import { formatBytes, getFileRevision } from "./modelsHelpers";
import type { HfGgufFile, ModelsModalProps } from "./modelsHelpers";
import { useCloudProviders } from "./useCloudProviders";
import { useHardwareMemory } from "./useHardwareMemory";
import { useModelHub } from "./useModelHub";
import { tr } from "../../translations/translate.ts";

export function useModelsModalState({ open, embedded, initialTab, onClose, onNotice }: ModelsModalProps) {
  const { locale, t } = useI18n();
  const nodes = useGraphStore((s) => s.nodes);
  const activeModelPath = useGraphStore((s) => s.activeModelPath);
  const setActiveModelPath = useGraphStore((s) => s.setActiveModelPath);
  const openTuningModal = useGraphStore((s) => s.openTuningModal);
  const activeDownloads = useGraphStore((s) => s.modelDownloads);
  const startModelDownload = useGraphStore((s) => s.startModelDownload);
  const cancelModelDownload = useGraphStore((s) => s.cancelModelDownload);
  const pauseModelDownload = useGraphStore((s) => s.pauseModelDownload);
  const resumeModelDownload = useGraphStore((s) => s.resumeModelDownload);

  const [hubTab, setHubTab] = useState<"local" | "discover" | "cloud">(
    initialTab ?? "local"
  );
  const [localModels, setLocalModels] = useState<LocalModelFile[]>([]);
  const [scanningLocal, setScanningLocal] = useState(false);
  const [modelDirectory, setModelDirectory] = useState("");
  const [savingDirectory, setSavingDirectory] = useState(false);
  const [directoryLoaded, setDirectoryLoaded] = useState(false);
  const [hasScannedLocal, setHasScannedLocal] = useState(false);
  const localScanSeq = useRef(0);
  const [clearingPartials, setClearingPartials] = useState(false);

  // Local filters
  const [localSearch, setLocalSearch] = useState("");
  const [familyFilter, setFamilyFilter] = useState<string>("Todos");
  const [expandedLocalGroup, setExpandedLocalGroup] = useState<string | null>(null);

  const [error, setError] = useState<string | null>(null);

  const graphModelPath = String(
    nodes.find((n) => n.data.kind === "local_model")?.data.config.modelPath ?? ""
  );
  const effectiveActivePath = activeModelPath || graphModelPath;

  const hardware = useHardwareMemory(open, locale);
  const hub = useModelHub({ active: hubTab === "discover", open, locale, setError });

  const refreshLocal = useCallback(() => {
    // Only the latest scan may update the list or clear the spinner.
    const seq = ++localScanSeq.current;
    setScanningLocal(true);
    invoke<LocalModelFile[]>("scan_local_models")
      .then((list) => {
        if (seq !== localScanSeq.current) return;
        setLocalModels(list);
      })
      .catch(() => {
        if (seq === localScanSeq.current) setLocalModels([]);
      })
      .finally(() => {
        if (seq !== localScanSeq.current) return;
        setScanningLocal(false);
        setHasScannedLocal(true);
      });
  }, [initialTab]);

  const saveDirectory = async (path: string) => {
    setSavingDirectory(true);
    try {
      const saved = await invoke<string>("set_model_directory", { path });
      setModelDirectory(saved);
      refreshLocal();
      return true;
    } catch (err) {
      setError(String(err));
      return false;
    } finally {
      setSavingDirectory(false);
    }
  };

  const selectModel = (modelPath: string) => {
    const local = localModels.find((m) => m.path === modelPath);
    if (local && isAuxiliaryModel(local)) return;
    const { modelPickNodeId, setNodeModel } = useGraphStore.getState();
    if (modelPickNodeId) setNodeModel(modelPickNodeId, modelPath);
    setActiveModelPath(modelPath);
    const short = modelPath.startsWith("cloud::")
      ? modelPath.split("::").slice(1).join("/")
      : (modelPath.split(/[\\/]/).pop() ?? modelPath);
    onNotice(tr(locale, "Selected model: {short}", { short }));
  };

  const cloud = useCloudProviders({ locale, effectiveActivePath, setActiveModelPath, selectModel, setError, onNotice });
  const { refreshCloudProviders } = cloud;

  useEffect(() => {
    if (!open) return;
    if (initialTab) {
      setHubTab(initialTab);
    }
    setError(null);
    refreshLocal();
    let current = true;
    setDirectoryLoaded(false);
    invoke<string>("get_model_directory")
      .then((path) => {
        if (current) {
          setModelDirectory(path);
          setDirectoryLoaded(true);
        }
      })
      .catch((err) => { if (current) setError(String(err)); });
    refreshCloudProviders();
    const onModelsChanged = () => refreshLocal();
    window.addEventListener("loors:models-changed", onModelsChanged);

    return () => {
      current = false;
      window.removeEventListener("loors:models-changed", onModelsChanged);
    };
  }, [open, initialTab, refreshLocal, refreshCloudProviders]);

  const localFamilies = useMemo(() => {
    const fams = new Set<string>();
    for (const m of localModels) {
      fams.add(parseGgufMetadata(m.path, m.size_mb * 1024 * 1024, m.architecture, m.is_projector).family);
    }
    return ["Todos", ...Array.from(fams)];
  }, [localModels]);

  const groupedLocalModels = useMemo(() => {
    const q = localSearch.trim().toLowerCase();
    const groups = new Map<
      string,
      {
        baseName: string;
        family: string;
        params: string | null;
        sourceLabel: string;
        items: { file: LocalModelFile; meta: ReturnType<typeof parseGgufMetadata> }[];
      }
    >();

    const folderOf = (path: string) => path.replace(/\\/g, "/").split("/").slice(0, -1).join("/");
    // Models first, so a vision projector can join the model that sits in its folder.
    const isProjectorFile = (f: LocalModelFile) =>
      parseGgufMetadata(f.path, f.size_mb * 1024 * 1024, f.architecture, f.is_projector).isMmproj;
    const ordered = [...localModels].sort((a, b) => Number(isProjectorFile(a)) - Number(isProjectorFile(b)));
    for (const file of ordered) {
      const meta = parseGgufMetadata(file.path, file.size_mb * 1024 * 1024, file.architecture, file.is_projector);
      if (meta.isMmproj) {
        const owner = Array.from(groups.values()).find((g) =>
          g.items.some((item) => {
            // The projector sits next to the model or in the folder above its quant subfolder.
            const model = folderOf(item.file.path);
            const projector = folderOf(file.path);
            return !item.meta.isMmproj && (model === projector || model.startsWith(`${projector}/`));
          }));
        if (owner) {
          owner.items.push({ file, meta });
          continue;
        }
      }
      if (familyFilter !== "Todos" && meta.family !== familyFilter) continue;
      if (
        q &&
        !file.name.toLowerCase().includes(q) &&
        !meta.baseName.toLowerCase().includes(q) &&
        !meta.quant.toLowerCase().includes(q) &&
        !meta.family.toLowerCase().includes(q)
      ) {
        continue;
      }
      const key = `${meta.family}::${meta.baseName}`;
      const existing = groups.get(key);
      if (existing) {
        existing.items.push({ file, meta });
      } else {
        groups.set(key, {
          baseName: meta.baseName,
          family: meta.family,
          params: meta.params,
          sourceLabel: meta.sourceLabel,
          items: [{ file, meta }],
        });
      }
    }
    const activeFirst = (paths: string[]) => Number(paths.includes(effectiveActivePath));
    return Array.from(groups.values()).sort((a, b) =>
      activeFirst(b.items.map(({ file }) => file.path)) - activeFirst(a.items.map(({ file }) => file.path))
    );
  }, [localModels, localSearch, familyFilter, effectiveActivePath]);

  const handleClearPartials = async () => {
    setClearingPartials(true);
    setError(null);
    try {
      const stats = await invoke<{ files: number; bytes: number }>("model_partial_stats");
      if (stats.files === 0) {
        onNotice(tr(locale, "No saved partial downloads."));
        return;
      }
      const confirmed = window.confirm(tr(locale, "Discard all saved partial downloads ({files} files, {bytes})? Complete models will not be deleted, but saved progress will be lost.", { files: stats.files, bytes: formatBytes(stats.bytes) }));
      if (!confirmed) return;
      const removed = await invoke<{ files: number; bytes: number }>("clear_model_partials", { expected: stats });
      onNotice(tr(locale, "Freed {bytes} of partial downloads.", { bytes: formatBytes(removed.bytes) }));
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    } finally {
      setClearingPartials(false);
    }
  };

  const handleDeleteLocalModel = async (file: LocalModelFile) => {
    if (
      !window.confirm(
        (tr(locale, "Permanently delete \"{name}\" from disk?", { name: file.name }))
      )
    ) {
      return;
    }
    setError(null);
    try {
      await invoke("delete_local_model", { path: file.path });
      if (effectiveActivePath === file.path) {
        setActiveModelPath("");
      }
      refreshLocal();
      window.dispatchEvent(new CustomEvent("loors:models-changed"));
      onNotice(tr(locale, "Model deleted: {name}", { name: file.name }));
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    }
  };

  const handleDownload = (repoId: string, file: HfGgufFile) => {
    const filename = file.filename;
    const revision = getFileRevision(file);
    if (!revision) {
      setError(tr(locale, "Invalid model revision. Refresh the listing."));
      return;
    }
    setError(null);
    void startModelDownload(repoId, filename, file.size_bytes, revision).then((savedPath) => {
      if (savedPath) {
        refreshLocal();
        onNotice?.(
          tr(locale, "Downloaded: {filename}", { filename })
        );
      }
    });
  };

  const findLocalMatch = (repoId: string, file: HfGgufFile): LocalModelFile | undefined => {
    const revision = getFileRevision(file);
    if (!revision) return undefined;
    const suffix = `/${repoId}/${revision}/${file.filename}`;
    return localModels.find((model) => {
      const normalized = model.path.replace(/\\/g, "/");
      return normalized.endsWith(suffix) &&
        model.size_mb === Math.floor(file.size_bytes / (1024 * 1024));
    });
  };

  return {
    ...hardware,
    ...hub,
    ...cloud,
    open,
    embedded,
    initialTab,
    onClose,
    onNotice,
    locale,
    t,
    hubTab,
    setHubTab,
    localModels,
    scanningLocal,
    hasScannedLocal,
    clearingPartials,
    localSearch,
    setLocalSearch,
    familyFilter,
    setFamilyFilter,
    expandedLocalGroup,
    setExpandedLocalGroup,
    error,
    setError,
    setActiveModelPath,
    openTuningModal,
    activeDownloads,
    cancelModelDownload,
    pauseModelDownload,
    resumeModelDownload,
    effectiveActivePath,
    refreshLocal,
    modelDirectory,
    savingDirectory,
    directoryLoaded,
    saveDirectory,
    localFamilies,
    groupedLocalModels,
    selectModel,
    handleClearPartials,
    handleDeleteLocalModel,
    handleDownload,
    findLocalMatch,
  };
}

export type ModelsModalState = ReturnType<typeof useModelsModalState>;
