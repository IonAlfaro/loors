/** State and actions of the model library, shared by its tabs. */

import {  } from "../ModalBackdrop";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {  } from "lucide-react";
import { invoke } from "../../lib/bridge";
import { useGraphStore } from "../../store/useGraphStore";
import { useI18n } from "../../i18n";
import {
  isAuxiliaryModel,
  parseGgufMetadata,
  type CloudProviderConfig,
  type LocalModelFile,
} from "../../types/graph";
import { formatBytes, getFileRevision } from "./modelsHelpers";
import type {
  HfModelRepo,
  HfGgufFile,
  HardwareSnapshot,
  ModelsModalProps,
  HfSortMode,
} from "./modelsHelpers";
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
  const [hasScannedLocal, setHasScannedLocal] = useState(false);
  const localScanSeq = useRef(0);
  const [clearingPartials, setClearingPartials] = useState(false);
  const [cloudProviders, setCloudProviders] = useState<CloudProviderConfig[]>([]);
  const [savedCloudProviders, setSavedCloudProviders] = useState<CloudProviderConfig[]>([]);
  const [savingCloud, setSavingCloud] = useState(false);
  const [fetchingProviderId, setFetchingProviderId] = useState<string | null>(null);
  const [providerErrors, setProviderErrors] = useState<Record<string, string>>({});
  const [providerModelSearch, setProviderModelSearch] = useState<Record<string, string>>({});
  const [expandedProviderId, setExpandedProviderId] = useState<string | null>(null);
  const [showKeyIds, setShowKeyIds] = useState<Record<string, boolean>>({});
  const [hardware, setHardware] = useState<HardwareSnapshot | null>(null);

  // Local filters
  const [localSearch, setLocalSearch] = useState("");
  const [familyFilter, setFamilyFilter] = useState<string>("Todos");
  const [expandedLocalGroup, setExpandedLocalGroup] = useState<string | null>(null);

  // HF Discover state
  const [query, setQuery] = useState("");
  const [sortBy, setSortBy] = useState<HfSortMode>("trendingScore");
  const [repos, setRepos] = useState<HfModelRepo[]>([]);
  const [selectedRepo, setSelectedRepo] = useState<string | null>(null);
  const [ggufFiles, setGgufFiles] = useState<HfGgufFile[]>([]);
  const [quantFilter, setQuantFilter] = useState("");
  const [searching, setSearching] = useState(false);
  const [loadingFiles, setLoadingFiles] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const graphModelPath = String(
    nodes.find((n) => n.data.kind === "local_model")?.data.config.modelPath ?? ""
  );
  const effectiveActivePath = activeModelPath || graphModelPath;


  const refreshLocal = useCallback(() => {
    // Only the latest scan may update the list or clear the spinner.
    const seq = ++localScanSeq.current;
    setScanningLocal(true);
    invoke<LocalModelFile[]>("scan_local_models")
      .then((list) => {
        if (seq !== localScanSeq.current) return;
        setLocalModels(list);
        if (list.length === 0 && !initialTab) {
          setHubTab((prev) => (prev === "local" ? "discover" : prev));
        }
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

  const refreshCloudProviders = useCallback(async () => {
    try {
      const list = await invoke<CloudProviderConfig[]>("get_cloud_providers");
      setCloudProviders(list);
      setSavedCloudProviders(list);
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    }
  }, []);

  // Only the answer to the last question counts: an earlier one may arrive after it.
  const repoFilesSeq = useRef(0);
  const searchSeq = useRef(0);
  // The tab searches by itself once; after that, only when asked to.
  const autoSearched = useRef(false);

  const openRepoFiles = useCallback(async (repoId: string) => {
    const seq = ++repoFilesSeq.current;
    setGgufFiles([]);
    setSelectedRepo(repoId);
    setLoadingFiles(true);
    setError(null);
    setQuantFilter("");
    try {
      const files = await invoke<HfGgufFile[]>("list_hf_gguf_files", {
        repoId,
      });
      if (seq === repoFilesSeq.current) setGgufFiles(files);
    } catch (err) {
      if (seq === repoFilesSeq.current) setError(typeof err === "string" ? err : tr(locale, "Could not list the GGUF files."));
    } finally {
      if (seq === repoFilesSeq.current) setLoadingFiles(false);
    }
  }, [locale]);

  const runSearch = useCallback(
    async (searchText: string, sortMode?: HfSortMode) => {
      const effectiveSort = sortMode ?? sortBy;
      const seq = ++searchSeq.current;
      autoSearched.current = true;
      repoFilesSeq.current++;
      setLoadingFiles(false);
      setSearching(true);
      setError(null);
      setSelectedRepo(null);
      setGgufFiles([]);
      try {
        const results = await invoke<HfModelRepo[]>("search_hf_models", {
          query: searchText,
          sort: effectiveSort,
        });
        if (seq !== searchSeq.current) return;
        setRepos(results);
        if (results.length > 0) {
          void openRepoFiles(results[0].id);
        }
      } catch (err) {
        if (seq !== searchSeq.current) return;
        setError(
          typeof err === "string"
            ? err
            : tr(locale, "Run Loors in desktop mode (Tauri) to browse and download models from Hugging Face.")
        );
      } finally {
        if (seq === searchSeq.current) setSearching(false);
      }
    },
    [openRepoFiles, sortBy, locale]
  );

  useEffect(() => {
    if (!open) return;
    if (initialTab) {
      setHubTab(initialTab);
    }
    setError(null);
    refreshLocal();
    refreshCloudProviders();
    let stopped = false;
    let pendingHardware = false;
    const refreshHardware = async () => {
      if (pendingHardware || stopped) return;
      pendingHardware = true;
      try {
        const snapshot = await invoke<HardwareSnapshot>("detect_hardware");
        if (!stopped) setHardware(snapshot);
      } catch {
        if (!stopped) setHardware(null);
      } finally {
        pendingHardware = false;
      }
    };
    void refreshHardware();
    const hardwareTimer = window.setInterval(() => void refreshHardware(), 15000);

    const onModelsChanged = () => refreshLocal();
    window.addEventListener("loors:models-changed", onModelsChanged);

    return () => {
      stopped = true;
      window.clearInterval(hardwareTimer);
      window.removeEventListener("loors:models-changed", onModelsChanged);
    };
  }, [open, initialTab, refreshLocal, refreshCloudProviders]);

  useEffect(() => {
    if (!open) {
      autoSearched.current = false;
    } else if (hubTab === "discover" && repos.length === 0 && !autoSearched.current) {
      void runSearch(query);
    }
  }, [open, hubTab, repos.length, query, runSearch]);

  const memoryBudget = useMemo(() => {
    if (!hardware) return { host: 0, gpu: 0, gpuMeasured: false, sharedLikely: false, metalWorkingSet: null };
    const gpuVram = Math.max(0, ...hardware.gpus.map((g) =>
      Number.isFinite(g.vram_mb) ? Math.max(0, g.vram_mb ?? 0) : 0));
    const ramGb = Number.isFinite(hardware.total_ram_mb)
      ? Math.max(0, hardware.total_ram_mb / 1024) : 0;
    // CPU/hybrid capacity is not a guarantee of full GPU offload.
    // Never add RAM and VRAM: integrated GPUs may share the same physical memory.
    const hostBudget = Math.max(0, ramGb - Math.max(4, ramGb * 0.28));
    const available = hardware.available_ram_mb;
    const currentHostBudget = typeof available === "number" && Number.isFinite(available)
      ? Math.min(hostBudget, Math.max(0, available / 1024 - 1))
      : hostBudget;
    // Backend classification is a hint, not a guarantee of GPU allocatable memory.
    const sharedLikely = hardware.shared_memory_likely ?? false;
    const free = hardware.largest_free_vram_mb;
    const gpuMeasured = typeof free === "number" && Number.isFinite(free) && free >= 0;
    const metal = hardware.metal_recommended_working_set_mb;
    const metalWorkingSet = typeof metal === "number" && Number.isFinite(metal) && metal > 0 ? metal / 1024 : null;
    return { host: currentHostBudget, gpu: (gpuMeasured ? free : gpuVram) / 1024, gpuMeasured, sharedLikely, metalWorkingSet };
  }, [hardware]);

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

  const filteredRepoFiles = useMemo(() => {
    const q = quantFilter.trim().toLowerCase();
    return ggufFiles.filter((f) => {
      if (!q) return true;
      const meta = parseGgufMetadata(f.filename, f.size_bytes);
      return (
        f.filename.toLowerCase().includes(q) ||
        meta.quant.toLowerCase().includes(q) ||
        meta.quantQuality.toLowerCase().includes(q)
      );
    });
  }, [ggufFiles, quantFilter]);

  const hfFileGroups = useMemo(() => {
    const variants: typeof filteredRepoFiles = [];
    const projectors: typeof filteredRepoFiles = [];
    for (const file of filteredRepoFiles) {
      const meta = parseGgufMetadata(file.filename, file.size_bytes);
      (meta.isMmproj ? projectors : variants).push(file);
    }
    return { variants, projectors };
  }, [filteredRepoFiles]);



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

  const updateProvider = (
    index: number,
    patch: Partial<CloudProviderConfig>
  ) => {
    setCloudProviders((prev) =>
      prev.map((p, idx) => (idx === index ? { ...p, ...patch } : p))
    );
  };

  const addCustomProvider = () => {
    const id = `custom-${Date.now().toString(36)}`;
    setCloudProviders((prev) => [
      ...prev,
      {
        id,
        name: tr(locale, "Custom endpoint"),
        kind: "openai_compat",
        baseUrl: "",
        apiKey: "",
        models: [],
        enabled: true,
      },
    ]);
    setExpandedProviderId(id);
  };

  /** Saves the list. If the stored one never loaded, its providers are added so they are not lost. */
  const storeProviders = async (providers: CloudProviderConfig[]) => {
    let all = providers;
    if (savedCloudProviders.length === 0) {
      const stored = await invoke<CloudProviderConfig[]>("get_cloud_providers");
      all = [...stored.filter((p) => !providers.some((own) => own.id === p.id)), ...providers];
    }
    await invoke("save_cloud_providers", { providers: all });
  };

  const handleFetchProviderModels = async (index: number) => {
    const prov = cloudProviders[index];
    if (!prov) return;
    setFetchingProviderId(prov.id);
    setProviderErrors((prev) => {
      const next = { ...prev };
      delete next[prov.id];
      return next;
    });
    try {
      const models = await invoke<string[]>("fetch_cloud_provider_models", {
        provider: prov,
      });
      const updated = cloudProviders.map((p, idx) =>
        idx === index ? { ...p, models, enabled: true } : p
      );
      await storeProviders(updated);
      await refreshCloudProviders();
      window.dispatchEvent(new CustomEvent("loors:providers-changed"));
      onNotice(tr(locale, "{name}: {count} models loaded", { name: prov.name, count: models.length }));
    } catch (err) {
      setProviderErrors((prev) => ({
        ...prev,
        [prov.id]: typeof err === "string" ? err : String(err),
      }));
    } finally {
      setFetchingProviderId(null);
    }
  };

  const removeProvider = async (prov: CloudProviderConfig) => {
    const persisted = savedCloudProviders.some((p) => p.id === prov.id);
    if (!persisted) {
      // Never saved: just drop the draft.
      setCloudProviders((prev) => prev.filter((p) => p.id !== prov.id));
      if (expandedProviderId === prov.id) setExpandedProviderId(null);
      return;
    }
    const label = prov.name.trim() || prov.baseUrl || prov.id;
    const confirmed = window.confirm(tr(locale, "Remove provider \"{label}\"? Its configuration and saved key will be deleted.", { label }));
    if (!confirmed) return;
    setSavingCloud(true);
    setError(null);
    try {
      // Commit only the removal; other unsaved edits stay as drafts.
      await invoke("save_cloud_providers", {
        providers: savedCloudProviders.filter((p) => p.id !== prov.id),
      });
      const fresh = await invoke<CloudProviderConfig[]>("get_cloud_providers");
      setSavedCloudProviders(fresh);
      setCloudProviders((prev) => prev.filter((p) => p.id !== prov.id));
      if (expandedProviderId === prov.id) setExpandedProviderId(null);
      if (effectiveActivePath.startsWith(`cloud::${prov.id}::`)) setActiveModelPath("");
      window.dispatchEvent(new CustomEvent("loors:providers-changed"));
      onNotice(tr(locale, "Provider removed: {label}", { label }));
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    } finally {
      setSavingCloud(false);
    }
  };

  const saveCloudProviders = async (silent = false) => {
    setSavingCloud(true);
    setError(null);
    try {
      await storeProviders(cloudProviders);
      await refreshCloudProviders();
      window.dispatchEvent(new CustomEvent("loors:providers-changed"));
      if (!silent) {
        onNotice(tr(locale, "Cloud / API providers saved"));
      }
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    } finally {
      setSavingCloud(false);
    }
  };

  const selectCloudModel = async (provider: CloudProviderConfig, modelId: string) => {
    const updated = cloudProviders.map((p) =>
      p.id === provider.id ? { ...p, enabled: true } : p
    );
    try {
      await storeProviders(updated);
      await refreshCloudProviders();
      window.dispatchEvent(new CustomEvent("loors:providers-changed"));
      selectModel(`cloud::${provider.id}::${modelId}`);
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    }
  };

  const enabledCloudCount = cloudProviders.filter((p) => p.enabled).length;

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

  const ramLabel = hardware
    ? `${Math.round(hardware.total_ram_mb / 1024)} GB RAM`
    : null;
  const gpuLabel = hardware?.gpus[0]
    ? `${hardware.gpus[0].name}${
        hardware.shared_memory_likely
          ? ` · ${tr(locale, "shared memory")}`
          : hardware.gpus[0].vram_mb
            ? ` (${Math.round(hardware.gpus[0].vram_mb / 1024)} GB VRAM)`
            : ""
      }`
    : null;

  const gtt = hardware?.largest_free_gtt_mb;
  const gttLabel = typeof gtt === "number" && Number.isFinite(gtt) && gtt >= 0
    ? `${(gtt / 1024).toFixed(1)} GiB GTT ${tr(locale, "free")}` : null;

  const metalLabel = memoryBudget.metalWorkingSet != null
    ? `${memoryBudget.metalWorkingSet.toFixed(1)} GiB Metal ${tr(locale, "recommended")}` : null;

  const dxgi = hardware?.dxgi_memory_budgets ?? [];
  const fmtBudget = (value: number | null) => value == null ? "—" : `${(value / 1024).toFixed(1)} GiB`;
  const dxgiDetails = dxgi.map((adapter) =>
    `${adapter.name}: ${tr(locale, "local usage/budget")} ${fmtBudget(adapter.local_usage_mb)} / ${fmtBudget(adapter.local_budget_mb)}; ${tr(locale, "non-local")} ${fmtBudget(adapter.nonlocal_usage_mb)} / ${fmtBudget(adapter.nonlocal_budget_mb)}`
  ).join("\n");

  return {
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
    setLocalModels,
    scanningLocal,
    setScanningLocal,
    hasScannedLocal,
    setHasScannedLocal,
    clearingPartials,
    setClearingPartials,
    cloudProviders,
    setCloudProviders,
    savedCloudProviders,
    setSavedCloudProviders,
    savingCloud,
    setSavingCloud,
    fetchingProviderId,
    setFetchingProviderId,
    providerErrors,
    setProviderErrors,
    providerModelSearch,
    setProviderModelSearch,
    expandedProviderId,
    setExpandedProviderId,
    showKeyIds,
    setShowKeyIds,
    hardware,
    setHardware,
    localSearch,
    setLocalSearch,
    familyFilter,
    setFamilyFilter,
    expandedLocalGroup,
    setExpandedLocalGroup,
    query,
    setQuery,
    sortBy,
    setSortBy,
    repos,
    setRepos,
    selectedRepo,
    setSelectedRepo,
    ggufFiles,
    setGgufFiles,
    quantFilter,
    setQuantFilter,
    searching,
    setSearching,
    loadingFiles,
    setLoadingFiles,
    error,
    setError,
    nodes,
    activeModelPath,
    setActiveModelPath,
    openTuningModal,
    activeDownloads,
    startModelDownload,
    cancelModelDownload,
    pauseModelDownload,
    resumeModelDownload,
    localScanSeq,
    graphModelPath,
    effectiveActivePath,
    refreshLocal,
    refreshCloudProviders,
    openRepoFiles,
    runSearch,
    memoryBudget,
    localFamilies,
    groupedLocalModels,
    filteredRepoFiles,
    hfFileGroups,
    selectModel,
    updateProvider,
    addCustomProvider,
    handleFetchProviderModels,
    removeProvider,
    saveCloudProviders,
    selectCloudModel,
    enabledCloudCount,
    handleClearPartials,
    handleDeleteLocalModel,
    handleDownload,
    findLocalMatch,
    ramLabel,
    gpuLabel,
    gtt,
    gttLabel,
    metalLabel,
    dxgi,
    fmtBudget,
    dxgiDetails,
  };
}

export type ModelsModalState = ReturnType<typeof useModelsModalState>;
