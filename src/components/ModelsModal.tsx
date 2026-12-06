import { ModalBackdrop } from "./ModalBackdrop";
import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Boxes,
  Check,
  ChevronDown,
  Cloud,
  Cpu,
  Download,
  ExternalLink,
  Eye,
  EyeOff,
  Globe,
  HardDrive,
  Heart,
  KeyRound,
  Pause,
  Play,
  Plus,
  RefreshCw,
  Save,
  Search,
  Settings,
  Trash2,
  X,
} from "lucide-react";
import { invoke } from "../lib/bridge";
import { PROVIDER_LOGOS } from "../lib/providerLogos";
import { useGraphStore } from "../store/useGraphStore";
import { useI18n } from "../i18n";
import {
  detectModelModalities,
  isDownloadInFlight,
  parseGgufMetadata,
  type CloudProviderConfig,
  type DxgiMemoryBudget,
  type LocalModelFile,
} from "../types/graph";

interface HfModelRepo {
  id: string;
  downloads: number;
  likes: number;
  last_modified?: string | null;
}

interface HfGgufFile {
  filename: string;
  size_bytes: number;
  download_url: string;
}

interface HardwareSnapshot {
  total_ram_mb: number;
  available_ram_mb?: number | null;
  largest_free_vram_mb?: number | null;
  largest_free_gtt_mb?: number | null;
  metal_recommended_working_set_mb?: number | null;
  dxgi_memory_budgets?: DxgiMemoryBudget[];
  shared_memory_likely?: boolean;
  gpus: { name: string; vendor: string; vram_mb: number | null }[];
}

interface ModelsModalProps {
  open: boolean;
  embedded?: boolean;
  initialTab?: "local" | "discover" | "cloud";
  onClose: () => void;
  onNotice: (msg: string) => void;
}

const STORED_API_KEY = "__LOORS_SECRET_REDACTED__";
const BUILTIN_PROVIDER_IDS = [
  "openai", "anthropic", "gemini", "github", "openrouter", "opencode",
  "deepseek", "qwen", "mistral", "xai", "groq", "moonshot", "zai", "together", "fireworks", "cerebras",
  "lmstudio", "ollama",
];
const LOCAL_PROVIDER_IDS = ["lmstudio", "ollama"];

const PROVIDER_BRAND: Record<
  string,
  { badge: string; color: string; bg: string; descEn: string; descEs: string; keyUrl?: string }
> = {
  openai: {
    badge: "OA",
    color: "var(--success)",
    bg: "color-mix(in srgb, var(--success) 14%, transparent)",
    descEn: "GPT-4o, o3, o4-mini & OpenAI API",
    descEs: "GPT-4o, o3, o4-mini y API de OpenAI",
    keyUrl: "https://platform.openai.com/api-keys",
  },
  anthropic: {
    badge: "AN",
    color: "var(--warning)",
    bg: "color-mix(in srgb, var(--warning) 14%, transparent)",
    descEn: "Claude Sonnet, Opus & Haiku",
    descEs: "Claude Sonnet, Opus y Haiku",
    keyUrl: "https://console.anthropic.com/settings/keys",
  },
  gemini: {
    badge: "GM",
    color: "var(--info)",
    bg: "color-mix(in srgb, var(--info) 14%, transparent)",
    descEn: "Gemini 2.5 Pro & Flash via Google AI",
    descEs: "Gemini 2.5 Pro y Flash vía Google AI",
    keyUrl: "https://aistudio.google.com/apikey",
  },
  github: {
    badge: "GH",
    color: "var(--text)",
    bg: "color-mix(in srgb, var(--overlay) 9%, transparent)",
    descEn: "GitHub Models & Copilot PAT",
    descEs: "GitHub Models y Copilot PAT",
    keyUrl: "https://github.com/settings/tokens",
  },
  openrouter: {
    badge: "OR",
    color: "var(--accent-fg)",
    bg: "color-mix(in srgb, var(--accent) 16%, transparent)",
    descEn: "Unified gateway for 200+ cloud models",
    descEs: "Pasarela unificada para +200 modelos cloud",
    keyUrl: "https://openrouter.ai/keys",
  },
  opencode: {
    badge: "OC",
    color: "var(--info)",
    bg: "color-mix(in srgb, var(--info) 16%, transparent)",
    descEn: "OpenCode Zen curated models API",
    descEs: "API de modelos curados OpenCode Zen",
    keyUrl: "https://opencode.ai/auth",
  },
  deepseek: {
    badge: "DS",
    color: "#4d6bfe",
    bg: "color-mix(in srgb, #4d6bfe 16%, transparent)",
    descEn: "DeepSeek V3 & R1 reasoning models",
    descEs: "Modelos DeepSeek V3 y de razonamiento R1",
    keyUrl: "https://platform.deepseek.com/api_keys",
  },
  qwen: {
    badge: "QW",
    color: "#615ced",
    bg: "color-mix(in srgb, #615ced 16%, transparent)",
    descEn: "Qwen models via Alibaba Cloud Model Studio (international)",
    descEs: "Modelos Qwen vía Alibaba Cloud Model Studio (internacional)",
    keyUrl: "https://www.alibabacloud.com/help/en/model-studio/get-api-key",
  },
  mistral: {
    badge: "MI",
    color: "#fa520f",
    bg: "color-mix(in srgb, #fa520f 16%, transparent)",
    descEn: "Mistral Large, Medium, Codestral & open models",
    descEs: "Mistral Large, Medium, Codestral y modelos abiertos",
    keyUrl: "https://console.mistral.ai/api-keys",
  },
  xai: {
    badge: "XA",
    color: "var(--text)",
    bg: "color-mix(in srgb, var(--overlay) 9%, transparent)",
    descEn: "Grok models from xAI",
    descEs: "Modelos Grok de xAI",
    keyUrl: "https://console.x.ai",
  },
  groq: {
    badge: "GQ",
    color: "#f55036",
    bg: "color-mix(in srgb, #f55036 16%, transparent)",
    descEn: "Very fast inference for open models",
    descEs: "Inferencia muy rápida de modelos abiertos",
    keyUrl: "https://console.groq.com/keys",
  },
  moonshot: {
    badge: "KM",
    color: "var(--text)",
    bg: "color-mix(in srgb, var(--overlay) 9%, transparent)",
    descEn: "Kimi models from Moonshot AI",
    descEs: "Modelos Kimi de Moonshot AI",
    keyUrl: "https://platform.moonshot.ai/console/api-keys",
  },
  zai: {
    badge: "ZA",
    color: "#3d7cf4",
    bg: "color-mix(in srgb, #3d7cf4 16%, transparent)",
    descEn: "GLM models from Z.ai (Zhipu)",
    descEs: "Modelos GLM de Z.ai (Zhipu)",
    keyUrl: "https://z.ai/manage-apikey/apikey-list",
  },
  together: {
    badge: "TG",
    color: "#0f6fff",
    bg: "color-mix(in srgb, #0f6fff 16%, transparent)",
    descEn: "Hosted open models: Llama, Qwen, DeepSeek and more",
    descEs: "Modelos abiertos alojados: Llama, Qwen, DeepSeek y más",
    keyUrl: "https://api.together.ai/settings/api-keys",
  },
  fireworks: {
    badge: "FW",
    color: "#a855f7",
    bg: "color-mix(in srgb, #a855f7 16%, transparent)",
    descEn: "Fast hosted open models",
    descEs: "Modelos abiertos alojados y rápidos",
    keyUrl: "https://fireworks.ai/account/api-keys",
  },
  cerebras: {
    badge: "CB",
    color: "#f15a29",
    bg: "color-mix(in srgb, #f15a29 16%, transparent)",
    descEn: "Wafer-scale inference for open models",
    descEs: "Inferencia a escala de oblea para modelos abiertos",
    keyUrl: "https://cloud.cerebras.ai",
  },
  lmstudio: {
    badge: "LM",
    color: "var(--accent-fg)",
    bg: "color-mix(in srgb, var(--accent) 14%, transparent)",
    descEn: "Local server on port 1234 (OpenAI / Anthropic + optional secret)",
    descEs: "Servidor local en puerto 1234 (OpenAI / Anthropic + secret opcional)",
  },
  ollama: {
    badge: "OL",
    color: "var(--info)",
    bg: "color-mix(in srgb, var(--info) 14%, transparent)",
    descEn: "Local server on port 11434 (OpenAI / Anthropic + optional secret)",
    descEs: "Servidor local en puerto 11434 (OpenAI / Anthropic + secret opcional)",
  },
};

type HfSortMode = "trendingScore" | "downloads" | "likes" | "lastModified";

const HF_SORT_OPTIONS: { id: HfSortMode; labelEn: string; labelEs: string }[] = [
  { id: "trendingScore", labelEn: "Trending", labelEs: "Tendencia" },
  { id: "downloads", labelEn: "Most Downloaded", labelEs: "Más descargados" },
  { id: "likes", labelEn: "Most Liked", labelEs: "Más valorados" },
  { id: "lastModified", labelEn: "Most Recent", labelEs: "Más recientes" },
];

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }
  return `${Math.max(1, Math.round(bytes / (1024 * 1024)))} MB`;
}

function getFileRevision(file: HfGgufFile): string | undefined {
  return /^https:\/\/huggingface\.co\/[^/]+\/[^/]+\/resolve\/([a-f0-9]{40})\//i.exec(file.download_url)?.[1]?.toLowerCase();
}

function formatCount(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}

function getHardwareFit(
  sizeGb: number,
  budgetGb: number,
  locale: "en" | "es"
): { label: string; cls: "fit-good" | "fit-warn" | "fit-heavy" } {
  if (!Number.isFinite(budgetGb) || !Number.isFinite(sizeGb) || budgetGb <= 0 || sizeGb <= 0) {
    return { label: locale === "es" ? "Sin estimación" : "Not estimated", cls: "fit-warn" };
  }
  if (sizeGb <= budgetGb * 0.68) {
    return { label: locale === "es" ? "Probable ajuste" : "Likely fit", cls: "fit-good" };
  }
  if (sizeGb <= budgetGb * 0.95) {
    return { label: locale === "es" ? "Ajustado" : "Tight", cls: "fit-warn" };
  }
  return { label: locale === "es" ? "Pesado" : "Heavy", cls: "fit-heavy" };
}

function getExecutionFit(sizeGb: number, budget: { host: number; gpu: number; gpuMeasured: boolean; sharedLikely: boolean; metalWorkingSet: number | null }, locale: "en" | "es") {
  const gpu = getHardwareFit(sizeGb, budget.gpu, locale);
  const host = getHardwareFit(sizeGb, budget.host, locale);
  if (gpu.cls === "fit-good" && budget.gpuMeasured) {
    return { ...gpu, label: locale === "es" ? "Pesos en VRAM libre" : "Weights fit free VRAM" };
  }
  if (host.cls === "fit-good") {
    if (budget.metalWorkingSet != null) {
      const metalFit = getHardwareFit(sizeGb, budget.metalWorkingSet, locale);
      if (metalFit.cls === "fit-good") {
        return { ...host, label: locale === "es" ? "Pesos dentro del umbral Metal" : "Weights within Metal guidance" };
      }
      return { cls: "fit-warn" as const, label: locale === "es" ? "Memoria Metal ajustada" : "Tight Metal memory" };
    }
    if (budget.sharedLikely) {
      return { ...host, label: locale === "es" ? "Pesos en RAM (GPU por verificar)" : "Weights fit RAM (GPU unverified)" };
    }
    return { ...host, label: locale === "es" ? "Pesos en RAM" : "Weights fit RAM" };
  }
  if (!budget.gpuMeasured && gpu.cls === "fit-good") {
    return { cls: "fit-warn" as const, label: locale === "es" ? "VRAM libre desconocida" : "Free VRAM unknown" };
  }
  return getHardwareFit(sizeGb, Math.max(budget.host, budget.gpu), locale);
}

export function ModelsModal({
  open,
  embedded = false,
  initialTab,
  onClose,
  onNotice,
}: ModelsModalProps) {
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

  const openRepoFiles = useCallback(async (repoId: string) => {
    setSelectedRepo(repoId);
    setLoadingFiles(true);
    setError(null);
    setQuantFilter("");
    try {
      const files = await invoke<HfGgufFile[]>("list_hf_gguf_files", {
        repoId,
      });
      setGgufFiles(files);
    } catch (err) {
      setError(typeof err === "string" ? err : "Error listando archivos GGUF.");
    } finally {
      setLoadingFiles(false);
    }
  }, []);

  const runSearch = useCallback(
    async (searchText: string, sortMode?: HfSortMode) => {
      const effectiveSort = sortMode ?? sortBy;
      setSearching(true);
      setError(null);
      setSelectedRepo(null);
      setGgufFiles([]);
      try {
        const results = await invoke<HfModelRepo[]>("search_hf_models", {
          query: searchText,
          sort: effectiveSort,
        });
        setRepos(results);
        if (results.length > 0) {
          void openRepoFiles(results[0].id);
        }
      } catch (err) {
        setError(
          typeof err === "string"
            ? err
            : locale === "es"
              ? "Ejecuta Loors en modo escritorio (Tauri) para buscar y descargar modelos de Hugging Face."
              : "Run Loors in desktop mode (Tauri) to browse and download models from Hugging Face."
        );
      } finally {
        setSearching(false);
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
    if (open && hubTab === "discover" && repos.length === 0 && !searching) {
      void runSearch(query);
    }
  }, [open, hubTab, repos.length, searching, query, runSearch]);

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

  if (!open) return null;

  const selectModel = (modelPath: string) => {
    const local = localModels.find((m) => m.path === modelPath);
    if (local && parseGgufMetadata(local.path, undefined, local.architecture, local.is_projector).isMmproj) return;
    setActiveModelPath(modelPath);
    const short = modelPath.startsWith("cloud::")
      ? modelPath.split("::").slice(1).join("/")
      : (modelPath.split(/[\\/]/).pop() ?? modelPath);
    onNotice(locale === "es" ? `Modelo seleccionado: ${short}` : `Selected model: ${short}`);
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
        name: locale === "es" ? "Endpoint personalizado" : "Custom endpoint",
        kind: "openai_compat",
        baseUrl: "",
        apiKey: "",
        models: [],
        enabled: true,
      },
    ]);
    setExpandedProviderId(id);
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
      await invoke("save_cloud_providers", { providers: updated });
      await refreshCloudProviders();
      window.dispatchEvent(new CustomEvent("loors:providers-changed"));
      onNotice(`${prov.name}: ${models.length} modelos cargados`);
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
    const confirmed = window.confirm(locale === "es"
      ? `¿Eliminar el proveedor "${label}"? Se borrará su configuración y su clave guardada.`
      : `Remove provider "${label}"? Its configuration and saved key will be deleted.`);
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
      onNotice(locale === "es" ? `Proveedor eliminado: ${label}` : `Provider removed: ${label}`);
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
      await invoke("save_cloud_providers", { providers: cloudProviders });
      await refreshCloudProviders();
      window.dispatchEvent(new CustomEvent("loors:providers-changed"));
      if (!silent) {
        onNotice("Proveedores Cloud / API guardados");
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
      await invoke("save_cloud_providers", { providers: updated });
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
        onNotice(locale === "es" ? "No hay descargas parciales guardadas." : "No saved partial downloads.");
        return;
      }
      const confirmed = window.confirm(locale === "es"
        ? `¿Descartar todas las descargas parciales (${stats.files} archivos, ${formatBytes(stats.bytes)})? No se eliminarán modelos completos, pero perderás el progreso guardado.`
        : `Discard all saved partial downloads (${stats.files} files, ${formatBytes(stats.bytes)})? Complete models will not be deleted, but saved progress will be lost.`);
      if (!confirmed) return;
      const removed = await invoke<{ files: number; bytes: number }>("clear_model_partials", { expected: stats });
      onNotice(locale === "es" ? `Liberados ${formatBytes(removed.bytes)} de descargas parciales.` : `Freed ${formatBytes(removed.bytes)} of partial downloads.`);
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    } finally {
      setClearingPartials(false);
    }
  };

  const handleDeleteLocalModel = async (file: LocalModelFile) => {
    if (
      !window.confirm(
        (locale === "es" ? `¿Seguro que quieres eliminar permanentemente "${file.name}" del disco?` : `Permanently delete "${file.name}" from disk?`)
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
      onNotice(locale === "es" ? `Modelo eliminado: ${file.name}` : `Model deleted: ${file.name}`);
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    }
  };

  const handleDownload = (repoId: string, file: HfGgufFile) => {
    const filename = file.filename;
    const revision = getFileRevision(file);
    if (!revision) {
      setError(locale === "es" ? "Revisión del modelo inválida. Actualiza el listado." : "Invalid model revision. Refresh the listing.");
      return;
    }
    setError(null);
    void startModelDownload(repoId, filename, file.size_bytes, revision).then((savedPath) => {
      if (savedPath) {
        refreshLocal();
        onNotice?.(
          locale === "es"
            ? `Modelo descargado: ${filename}`
            : `Downloaded: ${filename}`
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
        hardware.gpus[0].vram_mb
          ? ` (${Math.round(hardware.gpus[0].vram_mb / 1024)} GB VRAM)`
          : ""
      }`
    : null;

  const gtt = hardware?.largest_free_gtt_mb;
  const gttLabel = typeof gtt === "number" && Number.isFinite(gtt) && gtt >= 0
    ? `${(gtt / 1024).toFixed(1)} GiB GTT ${locale === "es" ? "libre" : "free"}` : null;

  const metalLabel = memoryBudget.metalWorkingSet != null
    ? `${memoryBudget.metalWorkingSet.toFixed(1)} GiB Metal ${locale === "es" ? "recomendados" : "recommended"}` : null;

  const dxgi = hardware?.dxgi_memory_budgets ?? [];
  const fmtBudget = (value: number | null) => value == null ? "—" : `${(value / 1024).toFixed(1)} GiB`;
  const dxgiDetails = dxgi.map((adapter) =>
    `${adapter.name}: ${locale === "es" ? "local uso/presupuesto" : "local usage/budget"} ${fmtBudget(adapter.local_usage_mb)} / ${fmtBudget(adapter.local_budget_mb)}; ${locale === "es" ? "no local" : "non-local"} ${fmtBudget(adapter.nonlocal_usage_mb)} / ${fmtBudget(adapter.nonlocal_budget_mb)}`
  ).join("\n");

  const content = (
    <>
      {!embedded ? (
        <div className="modal-header hub-header">
          <div className="hub-title-wrap">
            <div className="modal-title">
              <Boxes size={18} className="u-accent-fg" />
              <span>{t("models.title")}</span>
            </div>
            {(gpuLabel || ramLabel) && (
              <div className="hub-hw-pill" title={locale === "es" ? "GTT y el umbral recomendado por Metal no se suman a RAM o VRAM ni garantizan asignación." : "GTT and Metal's recommended working set are not additive with RAM or VRAM and do not guarantee allocation."}>
                <Cpu size={12} />
                <span>{[gpuLabel, ramLabel, gttLabel, metalLabel].filter(Boolean).join(" · ")}</span>
              </div>
            )}
            {dxgi.length > 0 && (
              <div className="hub-hw-pill" title={dxgiDetails + "\n" + (locale === "es" ? "Presupuesto del proceso Loors; no es VRAM libre global ni un límite del runtime." : "Loors process budget; not global free VRAM or the runtime's allocation limit.")}>
                <Cpu size={12} />
                <span>{locale === "es" ? "Presupuestos DXGI" : "DXGI budgets"}: {dxgi.map((adapter) => `${adapter.name} ${fmtBudget(adapter.local_budget_mb)}`).join(" · ")}</span>
              </div>
            )}
          </div>

          <div className="hub-tabs" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={hubTab === "local"}
              className={`hub-tab-btn ${hubTab === "local" ? "active" : ""}`}
              onClick={() => setHubTab("local")}
            >
              <HardDrive size={14} />
              <span>{t("models.tabLocal")}</span>
              <span className="hub-tab-count">{hasScannedLocal ? localModels.length : "…"}</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={hubTab === "discover"}
              className={`hub-tab-btn ${hubTab === "discover" ? "active" : ""}`}
              onClick={() => setHubTab("discover")}
            >
              <Globe size={14} />
              <span>{t("models.tabDiscover")}</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={hubTab === "cloud"}
              className={`hub-tab-btn ${hubTab === "cloud" ? "active" : ""}`}
              onClick={() => setHubTab("cloud")}
            >
              <Cloud size={14} />
              <span>{t("models.tabCloud")}</span>
              {enabledCloudCount > 0 && (
                <span className="hub-tab-count">{enabledCloudCount}</span>
              )}
            </button>
          </div>

          <button type="button" className="icon-btn" aria-label={t("models.close")} onClick={onClose}>
            <X size={16} />
          </button>
        </div>
      ) : initialTab !== "cloud" ? (
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, marginBottom: 12, flexWrap: "wrap" }}>
          <div className="hub-tabs" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={hubTab === "local"}
              className={`hub-tab-btn ${hubTab === "local" ? "active" : ""}`}
              onClick={() => setHubTab("local")}
            >
              <HardDrive size={14} />
              <span>{t("models.tabLocal")}</span>
              <span className="hub-tab-count">{hasScannedLocal ? localModels.length : "…"}</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={hubTab === "discover"}
              className={`hub-tab-btn ${hubTab === "discover" ? "active" : ""}`}
              onClick={() => setHubTab("discover")}
            >
              <Globe size={14} />
              <span>{t("models.tabDiscover")}</span>
            </button>
          </div>
          {(gpuLabel || ramLabel) && (
            <div className="hub-hw-pill">
              <Cpu size={12} />
              <span>{[gpuLabel, ramLabel].filter(Boolean).join(" · ")}</span>
            </div>
          )}
        </div>
      ) : null}

      <div className="hub-body" style={embedded ? { padding: 0 } : undefined}>
          {hubTab === "cloud" ? (() => {
            const connectedCount = cloudProviders.filter((p) => p.enabled && p.models.length > 0).length;
            const totalCloudModels = cloudProviders
              .filter((p) => p.enabled)
              .reduce((acc, p) => acc + p.models.length, 0);
            const isDirty = JSON.stringify(cloudProviders) !== JSON.stringify(savedCloudProviders);
            const es = locale === "es";

            const renderProviderRow = (prov: CloudProviderConfig) => {
              const idx = cloudProviders.findIndex((p) => p.id === prov.id);
              const isCustom = !BUILTIN_PROVIDER_IDS.includes(prov.id);
              const isLocalApi = LOCAL_PROVIDER_IDS.includes(prov.id);
              const isFetching = fetchingProviderId === prov.id;
              const provErr = providerErrors[prov.id];
              const isExpanded = expandedProviderId === prov.id;
              const isConnected = prov.enabled && prov.models.length > 0;
              const hasKey = prov.apiKey.trim().length > 0;
              const brand = PROVIDER_BRAND[prov.id] ?? {
                badge: (prov.name.trim().slice(0, 2) || "API").toUpperCase(),
                color: "var(--pink)",
                bg: "color-mix(in srgb, var(--pink) 14%, transparent)",
                descEn: prov.baseUrl || "Custom OpenAI-compatible or Anthropic API",
                descEs: prov.baseUrl || "API personalizada compatible con OpenAI o Anthropic",
              };
              const statusKind = isConnected ? "connected" : !prov.enabled && (hasKey || prov.models.length) ? "disabled" : hasKey ? "key" : "idle";
              const statusLabel = isConnected
                ? (es ? `${prov.models.length} modelos` : `${prov.models.length} models`)
                : statusKind === "disabled"
                  ? (es ? "Desactivado" : "Disabled")
                  : statusKind === "key"
                    ? (es ? "Clave guardada" : "Key saved")
                    : (es ? "Sin conectar" : "Not connected");
              const searchFilter = (providerModelSearch[prov.id] ?? "").trim().toLowerCase();
              const matchingModels = prov.models.filter((m) => !searchFilter || m.toLowerCase().includes(searchFilter));
              const visibleModels = matchingModels.slice(0, 60);
              const displayName = prov.name.trim() || (es ? "Sin nombre" : "Untitled");
              const logo = PROVIDER_LOGOS[prov.id];

              return (
                <div
                  key={prov.id}
                  className={`cloud-row-item ${isExpanded ? "is-expanded" : ""} ${isConnected ? "is-connected" : ""}`}
                >
                  <div className="cloud-row-head">
                    <button
                      type="button"
                      className="cloud-row-header"
                      id={`provider-${prov.id}`}
                      aria-expanded={isExpanded}
                      aria-controls={`provider-config-${prov.id}`}
                      onClick={() => setExpandedProviderId(isExpanded ? null : prov.id)}
                    >
                      {logo ? (
                        <span className={`cloud-brand-avatar has-logo is-${logo.mode}`} aria-hidden="true">
                          {logo.mode === "color" ? (
                            <img src={logo.src} alt="" draggable={false} />
                          ) : (
                            <span
                              className="cloud-brand-mask"
                              style={{ WebkitMaskImage: `url("${logo.src}")`, maskImage: `url("${logo.src}")` }}
                            />
                          )}
                        </span>
                      ) : (
                        <span
                          className="cloud-brand-avatar"
                          aria-hidden="true"
                          style={{ color: brand.color, background: brand.bg }}
                        >
                          {brand.badge}
                        </span>
                      )}
                      <span className="cloud-row-text">
                        <span className="cloud-row-name">{displayName}</span>
                        <span className="cloud-row-sub">{es ? brand.descEs : brand.descEn}</span>
                      </span>
                      <span className={`cloud-provider-status is-${statusKind}`}>
                        <span className="cloud-provider-status-dot" aria-hidden="true" />
                        {statusLabel}
                      </span>
                      <ChevronDown size={16} className="cloud-row-chevron" aria-hidden="true" />
                    </button>
                    {isCustom && (
                      <button
                        type="button"
                        className="icon-btn cloud-row-delete"
                        title={es ? "Eliminar proveedor" : "Remove provider"}
                        aria-label={es ? `Eliminar ${displayName}` : `Remove ${displayName}`}
                        disabled={savingCloud}
                        onClick={() => void removeProvider(prov)}
                      >
                        <Trash2 size={14} />
                      </button>
                    )}
                  </div>

                  <div id={`provider-config-${prov.id}`} className="cloud-row-drawer" hidden={!isExpanded} aria-labelledby={`provider-${prov.id}`}>
                    {isExpanded && idx >= 0 && (
                    <>
                      <div className="cloud-drawer-grid">
                        {isCustom && (
                          <label className="cloud-field-label">
                            <span>{es ? "Nombre" : "Provider name"}</span>
                            <input
                              type="text"
                              value={prov.name}
                              onChange={(e) => updateProvider(idx, { name: e.target.value })}
                              className="cloud-field-input"
                            />
                          </label>
                        )}
                        {(isCustom || isLocalApi) && (
                          <label className="cloud-field-label">
                            <span>{es ? "URL base" : "Base URL"}</span>
                            <input
                              type="text"
                              value={prov.baseUrl}
                              onChange={(e) => updateProvider(idx, { baseUrl: e.target.value })}
                              placeholder={
                                prov.id === "lmstudio"
                                  ? "http://127.0.0.1:1234/v1"
                                  : prov.id === "ollama"
                                    ? "http://127.0.0.1:11434/v1"
                                    : "https://api.example.com/v1"
                              }
                              className="cloud-field-input"
                            />
                          </label>
                        )}
                        {(isCustom || isLocalApi) && (
                          <label className="cloud-field-label">
                            <span>{es ? "Compatibilidad API" : "API compatibility"}</span>
                            <select
                              value={prov.kind}
                              onChange={(e) => updateProvider(idx, { kind: e.target.value })}
                              className="cloud-field-input"
                            >
                              <option value="openai_compat">OpenAI-compatible (/v1)</option>
                              <option value="anthropic">Anthropic (/v1/messages)</option>
                            </select>
                          </label>
                        )}

                        <label className="cloud-field-label">
                          <div className="cloud-label-head">
                            <span>
                              {isLocalApi
                                ? es ? "Token / Secret del servidor (opcional)" : "Server token / secret (optional)"
                                : t("models.apiKey")}
                            </span>
                            {brand.keyUrl && (
                              <a href={brand.keyUrl} target="_blank" rel="noreferrer" className="cloud-key-link">
                                <span>{es ? "Obtener clave" : "Get API key"}</span>
                                <ExternalLink size={12} />
                              </a>
                            )}
                          </div>
                          <div className="cloud-key-input-wrap">
                            <KeyRound size={14} className="cloud-key-icon" />
                            <input
                              type={showKeyIds[prov.id] ? "text" : "password"}
                              value={prov.apiKey === STORED_API_KEY ? "" : prov.apiKey}
                              autoComplete="off"
                              spellCheck={false}
                              onChange={(e) => updateProvider(idx, { apiKey: e.target.value })}
                              placeholder={
                                prov.apiKey === STORED_API_KEY
                                  ? es ? "Clave guardada — escribe para sustituirla" : "Saved key — type to replace"
                                  : isLocalApi
                                    ? es ? "Opcional — Bearer token o ${ENV_VAR}" : "Optional — Bearer token or ${ENV_VAR}"
                                    : "sk-... or ${API_KEY}"
                              }
                              className="cloud-field-input"
                            />
                            <button
                              type="button"
                              className="cloud-eye-btn"
                              title={showKeyIds[prov.id] ? (es ? "Ocultar" : "Hide") : (es ? "Mostrar" : "Show")}
                              onClick={() => setShowKeyIds((prev) => ({ ...prev, [prov.id]: !prev[prov.id] }))}
                            >
                              {showKeyIds[prov.id] ? <EyeOff size={14} /> : <Eye size={14} />}
                            </button>
                          </div>
                          {prov.apiKey === STORED_API_KEY && (
                            <button
                              type="button"
                              className="cloud-key-link cloud-key-remove"
                              disabled={savingCloud || fetchingProviderId !== null}
                              onClick={() => updateProvider(idx, { apiKey: "" })}
                            >
                              {es ? "Quitar clave guardada (al guardar)" : "Remove saved key (on save)"}
                            </button>
                          )}
                        </label>
                      </div>

                      <div className="cloud-drawer-actions">
                        <div className="cloud-drawer-actions-left">
                          <button
                            type="button"
                            className="btn-primary"
                            disabled={isFetching}
                            onClick={() => void handleFetchProviderModels(idx)}
                          >
                            <RefreshCw size={12} className={isFetching ? "spin" : ""} />
                            <span>
                              {isFetching
                                ? t("models.fetching")
                                : prov.models.length > 0
                                  ? t("models.refreshModels")
                                  : t("models.connectLoad")}
                            </span>
                          </button>
                          <label className="cloud-provider-enable">
                            <input
                              type="checkbox"
                              role="switch"
                              checked={prov.enabled}
                              onChange={() => updateProvider(idx, { enabled: !prov.enabled })}
                            />
                            <span>{es ? "Habilitado" : "Enabled"}</span>
                          </label>
                        </div>
                        {isCustom && (
                          <button
                            type="button"
                            className="btn-secondary cloud-danger-btn"
                            disabled={savingCloud}
                            onClick={() => void removeProvider(prov)}
                          >
                            <Trash2 size={12} />
                            <span>{es ? "Eliminar proveedor" : "Remove provider"}</span>
                          </button>
                        )}
                      </div>

                      {provErr && (
                        <div className="cloud-drawer-error" role="alert">{provErr}</div>
                      )}

                      {prov.models.length > 0 && (
                        <div className="cloud-models-block">
                          <div className="cloud-models-head">
                            <span>
                              {es ? "Modelos" : "Models"}
                              <span className="cloud-models-count">
                                {searchFilter ? `${matchingModels.length} / ${prov.models.length}` : prov.models.length}
                              </span>
                            </span>
                            {prov.models.length > 8 && (
                              <div className="cloud-models-search">
                                <Search size={12} />
                                <input
                                  type="text"
                                  value={providerModelSearch[prov.id] ?? ""}
                                  onChange={(e) =>
                                    setProviderModelSearch((prev) => ({ ...prev, [prov.id]: e.target.value }))
                                  }
                                  placeholder={es ? "Filtrar modelos…" : "Filter models…"}
                                />
                              </div>
                            )}
                          </div>
                          <div className="cloud-models-tray" aria-label={es ? "Modelos del proveedor" : "Provider models"}>
                            {visibleModels.map((mid) => {
                              const uri = `cloud::${prov.id}::${mid}`;
                              const isActive = effectiveActivePath === uri;
                              return (
                                <button
                                  key={mid}
                                  type="button"
                                  className={`chip ${isActive ? "active" : ""}`}
                                  aria-pressed={isActive}
                                  title={mid}
                                  onClick={() => void selectCloudModel(prov, mid)}
                                >
                                  {isActive && <Check size={12} style={{ marginRight: 4, verticalAlign: -1 }} />}
                                  <span>{mid}</span>
                                </button>
                              );
                            })}
                            {matchingModels.length > visibleModels.length && (
                              <span className="cloud-models-more">
                                {es
                                  ? `+${matchingModels.length - visibleModels.length} más — filtra para verlos`
                                  : `+${matchingModels.length - visibleModels.length} more — filter to find them`}
                              </span>
                            )}
                            {matchingModels.length === 0 && (
                              <span className="cloud-models-more">{es ? "Sin coincidencias" : "No matches"}</span>
                            )}
                          </div>
                        </div>
                      )}
                    </>
                    )}
                  </div>
                </div>
              );
            };

            const cloudList = cloudProviders.filter((p) => BUILTIN_PROVIDER_IDS.includes(p.id) && !LOCAL_PROVIDER_IDS.includes(p.id));
            const localList = cloudProviders.filter((p) => LOCAL_PROVIDER_IDS.includes(p.id));
            const customList = cloudProviders.filter((p) => !BUILTIN_PROVIDER_IDS.includes(p.id));

            return (
            <div className="hub-local-view cloud-view">
              <div className="cloud-summary-bar">
                <div className="cloud-summary-meta">
                  <span className={`cloud-status-dot ${connectedCount > 0 ? "online" : ""}`} />
                  <span>
                    {connectedCount > 0
                      ? es
                        ? `${connectedCount} conectado(s) · ${totalCloudModels} modelos disponibles`
                        : `${connectedCount} connected · ${totalCloudModels} models available`
                      : es
                        ? "Conecta un proveedor con tu clave API o un endpoint local"
                        : "Connect a provider with your API key or a local endpoint"}
                  </span>
                  {isDirty && (
                    <span className="cloud-unsaved-pill">{es ? "Cambios sin guardar" : "Unsaved changes"}</span>
                  )}
                </div>
                <div className="cloud-summary-actions">
                  {isDirty && (
                    <button
                      type="button"
                      className="btn-secondary"
                      disabled={savingCloud}
                      onClick={() => setCloudProviders(savedCloudProviders)}
                    >
                      <span>{es ? "Descartar" : "Discard"}</span>
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn-primary"
                    disabled={savingCloud || !isDirty}
                    onClick={() => void saveCloudProviders(false)}
                  >
                    <Save size={14} />
                    <span>{savingCloud ? t("models.saving") : t("models.save")}</span>
                  </button>
                </div>
              </div>

              <div className="cloud-scroll">
                <section className="cloud-section">
                  <h4 className="cloud-section-title">
                    <Cloud size={14} />
                    <span>{es ? "Proveedores cloud" : "Cloud providers"}</span>
                  </h4>
                  <div className="cloud-provider-list">{cloudList.map(renderProviderRow)}</div>
                </section>

                <section className="cloud-section">
                  <h4 className="cloud-section-title">
                    <HardDrive size={14} />
                    <span>{es ? "Servidores locales" : "Local servers"}</span>
                  </h4>
                  <div className="cloud-provider-list">{localList.map(renderProviderRow)}</div>
                </section>

                <section className="cloud-section">
                  <h4 className="cloud-section-title">
                    <Settings size={14} />
                    <span>{es ? "Personalizados" : "Custom"}</span>
                    {customList.length > 0 && <span className="cloud-section-count">{customList.length}</span>}
                  </h4>
                  <div className="cloud-provider-list">
                    {customList.map(renderProviderRow)}
                    <button type="button" className="cloud-add-row" onClick={addCustomProvider}>
                      <Plus size={14} />
                      <span>{t("models.addCustom")}</span>
                      <small>{es ? "Cualquier API compatible con OpenAI o Anthropic" : "Any OpenAI- or Anthropic-compatible API"}</small>
                    </button>
                  </div>
                </section>
              </div>
            </div>
            );
          })() : hubTab === "local" ? (
            <div className="hub-local-view">
              <div className="hub-toolbar local-model-toolbar">
                <div className="hub-search-box">
                  <Search size={14} className="hub-search-icon" />
                  <input
                    type="text"
                    value={localSearch}
                    onChange={(e) => setLocalSearch(e.target.value)}
                    placeholder={
                      locale === "es"
                        ? "Buscar modelo, familia o variante…"
                        : "Search model, family, or quantization…"
                    }
                  />
                  {localSearch && (
                    <button
                      type="button"
                      className="icon-btn"
                      onClick={() => setLocalSearch("")}
                    >
                      <X size={12} />
                    </button>
                  )}
                </div>
                {localFamilies.length > 2 && (
                  <select className="cloud-field-input local-family-filter"
                    aria-label={locale === "es" ? "Familia del modelo" : "Model family"}
                    value={familyFilter} onChange={(event) => setFamilyFilter(event.target.value)}>
                    {localFamilies.map((family) => (
                      <option key={family} value={family}>
                        {family === "Todos" ? (locale === "es" ? "Todas las familias" : "All families") : family}
                      </option>
                    ))}
                  </select>
                )}
                <button
                  type="button"
                  className="btn-secondary"
                  title={locale === "es" ? "Volver a buscar modelos locales" : "Scan for local models again"}
                  disabled={scanningLocal}
                  aria-busy={scanningLocal}
                  onClick={refreshLocal}
                >
                  <RefreshCw size={14} className={scanningLocal ? "spin" : ""} />
                  <span>
                    {scanningLocal
                      ? locale === "es" ? "Escaneando…" : "Scanning…"
                      : locale === "es" ? "Reescanear" : "Rescan"}
                  </span>
                </button>
                <button
                  type="button"
                  className="btn-secondary btn-quiet"
                  title={locale === "es" ? "Eliminar descargas incompletas (.part)" : "Delete incomplete downloads (.part)"}
                  disabled={clearingPartials}
                  onClick={() => void handleClearPartials()}
                >
                  <Trash2 size={14} />
                  <span>{locale === "es" ? "Limpiar parciales" : "Clear partials"}</span>
                </button>
              </div>

              {scanningLocal && !hasScannedLocal ? (
                <div className="local-scan-state" role="status" aria-live="polite">
                  <div className="local-scan-head">
                    <RefreshCw size={14} className="spin" />
                    <span>{locale === "es" ? "Buscando modelos locales…" : "Scanning for local models…"}</span>
                  </div>
                  <p>
                    {locale === "es"
                      ? "Leyendo las carpetas de modelos y las cabeceras GGUF. Puedes seguir usando la app mientras tanto."
                      : "Reading model folders and GGUF headers. You can keep using the app meanwhile."}
                  </p>
                  {[0, 1, 2].map((i) => (
                    <div key={i} className="local-scan-skeleton" style={{ animationDelay: `${i * 120}ms` }}>
                      <span className="local-scan-skel-icon" />
                      <span className="local-scan-skel-lines">
                        <span />
                        <span />
                      </span>
                    </div>
                  ))}
                </div>
              ) : groupedLocalModels.length === 0 ? (
                <div className="hub-empty-box">
                  <HardDrive size={28} style={{ color: "var(--subtle)" }} />
                  <strong>
                    {localModels.length === 0
                      ? locale === "es"
                        ? "No hay archivos .gguf locales todavía"
                        : "No local .gguf models yet"
                      : locale === "es"
                        ? "Ningún modelo coincide con tu búsqueda"
                        : "No models match your search"}
                  </strong>
                  <p>
                    {localModels.length === 0
                      ? locale === "es"
                        ? "Loors detecta automáticamente modelos descargados en LM Studio y en su carpeta local, o puedes descargar cuantizaciones ahora desde Hugging Face."
                        : "Loors automatically detects GGUF models from LM Studio and its local folder, or you can download quantizations directly from Hugging Face."
                      : locale === "es"
                        ? "Prueba limpiando el filtro o explorando nuevos modelos en Hugging Face."
                        : "Try clearing the filter or exploring models on Hugging Face."}
                  </p>
                  <button
                    type="button"
                    className="btn-primary"
                    onClick={() => setHubTab("discover")}
                  >
                    <Globe size={14} />
                    <span>
                      {locale === "es"
                        ? "Explorar modelos en Hugging Face"
                        : "Explore models on Hugging Face"}
                    </span>
                  </button>
                </div>
              ) : (
                <ul className="local-model-list">
                  {groupedLocalModels.map((group, groupIndex) => {
                    const groupKey = `${group.family}::${group.baseName}`;
                    const expanded = expandedLocalGroup === groupKey;
                    const detailsId = `downloaded-model-details-${groupIndex}`;
                    const caps = detectModelModalities(group.baseName, false);
                    const hasLocalMmproj = group.items.some(({ file }) => {
                      const parent = file.path.replace(/\\/g, "/").split("/").slice(0, -1).join("/");
                      return localModels.some((model) => {
                        if (!parseGgufMetadata(model.name, model.size_mb * 1024 * 1024, model.architecture, model.is_projector).isMmproj) return false;
                        const projector = model.path.replace(/\\/g, "/").split("/").slice(0, -1).join("/");
                        return parent === projector || parent.startsWith(`${projector}/`);
                      });
                    });
                    return (
                      <li key={groupKey}>
                        {group.items.map(({ file, meta }, index) => {
                          const active = effectiveActivePath === file.path;
                          const sizeGb = file.size_mb / 1024;
                          const fit = getExecutionFit(sizeGb, memoryBudget, locale);
                          return (
                            <div key={file.path} className="local-model-row" data-active={active}>
                              {index === 0
                                ? <span className="local-model-list-icon"><HardDrive size={16} /></span>
                                : <span aria-hidden="true" />}
                              <div className="local-model-row-info">
                                {index === 0 && <strong className="truncate-text" title={group.baseName}>{group.baseName}</strong>}
                                {index > 0 && meta.isMmproj && (
                                  <span className="local-model-subtitle truncate-text"
                                    title={locale === "es" ? "Se usa junto al modelo para entender imágenes." : "Used with the model to understand images."}>
                                    {locale === "es" ? "Proyector de visión" : "Vision projector"}
                                  </span>
                                )}
                                <div className="local-model-row-meta">
                                  <code>{meta.quant}</code>
                                  <span className="tabular-nums">{sizeGb >= 1 ? `${sizeGb.toFixed(2)} GB` : `${file.size_mb} MB`}</span>
                                  {!meta.isMmproj && <span className={`local-model-fit ${fit.cls}`} title={locale === "es" ? `Presupuesto RAM: ${memoryBudget.host.toFixed(1)} GiB; VRAM ${memoryBudget.gpuMeasured ? "libre medida" : "total; libre desconocida"}: ${memoryBudget.gpu.toFixed(1)} GiB. No se suman. No incluye contexto ni garantiza ejecución en GPU.` : `Host budget: ${memoryBudget.host.toFixed(1)} GiB; ${memoryBudget.gpuMeasured ? "measured free VRAM" : "total VRAM; free unknown"}: ${memoryBudget.gpu.toFixed(1)} GiB. Not additive. Excludes context and does not guarantee GPU offload.`}>{fit.label}</span>}
                                </div>
                              </div>
                              <div className="local-model-row-actions">
                                {!meta.isMmproj && (
                                  <button type="button" className="icon-btn"
                                    aria-label={locale === "es" ? "Ajustes de inferencia" : "Inference settings"}
                                    title={locale === "es" ? "Ajustes de inferencia" : "Inference settings"}
                                    onClick={() => openTuningModal(file.path)}>
                                    <Settings size={16} />
                                  </button>
                                )}
                                {meta.isMmproj ? (
                                  // A vision projector is an add-on of a model, never a model to run on its own.
                                  index === 0 ? (
                                    <span className="local-model-fit" title={locale === "es" ? "Se usa junto al modelo de su carpeta para entender imágenes." : "Used with the model in its folder to understand images."}>
                                      {locale === "es" ? "Proyector de visión" : "Vision projector"}
                                    </span>
                                  ) : null
                                ) : (
                                <button type="button" className="btn-secondary local-model-select" aria-pressed={active}
                                  onClick={() => { if (!active) selectModel(file.path); }}>
                                  {active && <Check size={14} />}
                                  {active ? (locale === "es" ? "Activo" : "Active") : (locale === "es" ? "Seleccionar" : "Select")}
                                </button>
                                )}
                                {index === 0 ? (
                                  <button type="button" className="icon-btn local-model-expand" aria-expanded={expanded} aria-controls={detailsId}
                                    aria-label={locale === "es" ? "Detalles del modelo" : "Model details"}
                                    title={locale === "es" ? "Detalles del modelo" : "Model details"}
                                    onClick={() => setExpandedLocalGroup(expanded ? null : groupKey)}>
                                    <ChevronDown size={16} />
                                  </button>
                                ) : <span className="local-model-expand-space" />}
                              </div>
                            </div>
                          );
                        })}
                        <div id={detailsId} className="local-model-details" hidden={!expanded}>
                          <p>
                            {[
                              group.family, group.params, group.sourceLabel,
                              caps.text && (locale === "es" ? "Texto" : "Text"),
                              caps.vision && (hasLocalMmproj
                                ? (locale === "es" ? "Imágenes (proyector candidato)" : "Images (candidate projector)")
                                : (locale === "es" ? "Imágenes (requiere mmproj)" : "Images (requires mmproj)")),
                              caps.thinking && (locale === "es" ? "Razonamiento" : "Reasoning"),
                              caps.tools && (locale === "es" ? "Herramientas" : "Tools"),
                            ].filter(Boolean).join(" · ")}
                          </p>
                          {group.items.map(({ file, meta }) => (
                            <div className="local-model-file" key={file.path}>
                              <div>
                                <p>{meta.quant} · {meta.quantQuality}{meta.recommended
                                  ? (locale === "es" ? " · Recomendado" : " · Recommended") : ""}</p>
                                <code>{file.path}</code>
                              </div>
                              <button type="button" className="icon-btn danger"
                                title={locale === "es" ? `Eliminar ${file.name} del disco` : `Delete ${file.name} from disk`}
                                aria-label={locale === "es" ? `Eliminar ${file.name}` : `Delete ${file.name}`}
                                onClick={() => void handleDeleteLocalModel(file)}>
                                <Trash2 size={14} />
                              </button>
                            </div>
                          ))}
                        </div>
                      </li>
                    );
                  })}
                </ul>
              )}
            </div>
          ) : (
            <div className="hub-discover-view">
              <div className="hub-toolbar hf-search-toolbar">
                <div className="hub-search-box">
                  <Search size={14} className="hub-search-icon" />
                  <input
                    type="text"
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") void runSearch(query);
                    }}
                    placeholder={
                      locale === "es"
                        ? "Buscar modelos GGUF en Hugging Face..."
                        : "Search GGUF models on Hugging Face..."
                    }
                  />
                </div>
                <select className="cloud-field-input hf-sort-select" aria-label={locale === "es" ? "Orden de resultados" : "Sort results"}
                  value={sortBy} onChange={(event) => {
                    const next = event.target.value as HfSortMode;
                    setSortBy(next);
                    void runSearch(query, next);
                  }}>
                  {HF_SORT_OPTIONS.map((option) => (
                    <option key={option.id} value={option.id}>{locale === "es" ? option.labelEs : option.labelEn}</option>
                  ))}
                </select>
                <button
                  type="button"
                  className="btn-primary"
                  disabled={searching}
                  onClick={() => void runSearch(query)}
                >
                  <Search size={14} />
                  <span>
                    {searching
                      ? locale === "es"
                        ? "Buscando…"
                        : "Searching…"
                      : locale === "es"
                        ? "Buscar en HF"
                        : "Search HF"}
                  </span>
                </button>
              </div>

              <div className="hf-split-pane">
                <div className="hf-repos-col">
                  <div className="hf-pane-title">
                    {locale === "es"
                      ? `Repositorios · ${repos.length}`
                      : `Repositories · ${repos.length}`}
                  </div>
                  <div className="hf-repos-list">
                    {searching && (
                      <div className="hw-note">
                        {locale === "es"
                          ? "Consultando Hugging Face…"
                          : "Querying Hugging Face…"}
                      </div>
                    )}
                    {!searching && repos.length === 0 && (
                      <div className="hw-note">
                        {locale === "es"
                          ? "Busca arriba un modelo para ver sus cuantizaciones GGUF."
                          : "Search for a model above to inspect its GGUF quantizations."}
                      </div>
                    )}
                    {repos.map((repo) => {
                      const [author, name] = repo.id.includes("/") ? repo.id.split("/", 2) : ["HF", repo.id];
                      const active = selectedRepo === repo.id;
                      return (
                        <button key={repo.id} type="button" title={repo.id} aria-pressed={active}
                          className={`hf-repo-card ${active ? "active" : ""}`}
                          onClick={() => void openRepoFiles(repo.id)}>
                          <span className="hf-repo-name truncate-text">{name}</span>
                          <span className="hf-repo-stats tabular-nums">
                            <span className="hf-author truncate-text">{author}</span>
                            <span><Download size={12} /> {formatCount(repo.downloads)}</span>
                            <span><Heart size={12} /> {formatCount(repo.likes)}</span>
                          </span>
                        </button>
                      );
                    })}
                  </div>
                </div>

                <div className="hf-quants-col">
                  <div className="hf-quants-head">
                    <div>
                      <div className="hf-pane-title">
                        {locale === "es" ? "Archivos GGUF" : "GGUF files"}
                      </div>
                      {selectedRepo && (
                        <div className="hf-selected-repo-id truncate-text" title={selectedRepo}>{selectedRepo}</div>
                      )}
                    </div>
                    {ggufFiles.length > 0 && (
                      <input
                        type="text"
                        className="hf-quant-filter"
                        aria-label={locale === "es" ? "Filtrar archivos" : "Filter files"}
                        placeholder={
                          locale === "es"
                            ? "Filtrar Q4_K_M, Q8_0..."
                            : "Filter Q4_K_M, Q8_0..."
                        }
                        value={quantFilter}
                        onChange={(e) => setQuantFilter(e.target.value)}
                      />
                    )}
                  </div>

                  <div className="hf-quants-list">
                    {!selectedRepo ? (
                      <div className="hw-note">
                        {locale === "es"
                          ? "Selecciona un repositorio a la izquierda para inspeccionar todas sus cuantizaciones y tamaños."
                          : "Select a repository on the left to inspect all its quantizations and sizes."}
                      </div>
                    ) : loadingFiles ? (
                      <div className="hw-note">
                        {locale === "es"
                          ? "Cargando árbol de cuantizaciones GGUF…"
                          : "Loading GGUF quantization tree…"}
                      </div>
                    ) : filteredRepoFiles.length === 0 ? (
                      <div className="hw-note">
                        {locale === "es"
                          ? "No se encontraron archivos `.gguf` con ese filtro en este repositorio."
                          : "No `.gguf` files matched that filter in this repository."}
                      </div>
                    ) : (
                      [...hfFileGroups.variants, ...hfFileGroups.projectors].map((f, index) => {
                        const meta = parseGgufMetadata(f.filename, f.size_bytes);
                        const fit = getExecutionFit(meta.sizeGb, memoryBudget, locale);
                        const localMatch = findLocalMatch(selectedRepo, f);
                        const dlKey = `${selectedRepo}::${f.filename}`;
                        const dlItem = activeDownloads[dlKey];
                        const isThisDownloading = dlItem ? isDownloadInFlight(dlItem.stage) : false;
                        const isThisPaused = dlItem?.stage === "paused";
                        const thisPct = dlItem?.percent;
                        const thisSpeed =
                          dlItem?.speed_bps && dlItem.speed_bps > 0
                            ? dlItem.speed_bps >= 1024 * 1024
                              ? `${(dlItem.speed_bps / (1024 * 1024)).toFixed(1)} MB/s`
                              : `${Math.round(dlItem.speed_bps / 1024)} KB/s`
                            : null;
                        return (
                          <Fragment key={f.filename}>
                            {(index === 0 || index === hfFileGroups.variants.length) && (
                              <h4 className="hf-file-section-label">
                                {meta.isMmproj
                                  ? (locale === "es" ? "Proyectores de visión · mmproj" : "Vision projectors · mmproj")
                                  : (locale === "es" ? "Variantes del modelo" : "Model variants")}
                              </h4>
                            )}
                          <div className="hf-file-row">
                            <div className="hf-file-row-info">
                              <div className="hf-file-meta">
                                <code>{meta.quant}</code>
                                <span className="truncate-text" title={meta.quantQuality}>
                                  {meta.isMmproj ? (locale === "es" ? "Proyector" : "Projector") : meta.quantQuality}
                                </span>
                                {meta.recommended && <span className="hf-file-recommended">{locale === "es" ? "Recomendado" : "Recommended"}</span>}
                              </div>
                              <div className="hf-file-name truncate-text" title={f.filename}>{f.filename.split("/").pop()?.replace(/-00001-of-\d{5}(?=\.gguf$)/i, "")}{/-00001-of-\d{5}\.gguf$/i.test(f.filename) && ` · ${Number(f.filename.match(/-of-(\d{5})\.gguf$/i)?.[1])} ${locale === "es" ? "fragmentos" : "shards"}`}</div>
                                {isThisDownloading && (
                                  <div className="quant-inline-dl">
                                    <div className="dl-progress-track">
                                      <div
                                        className="dl-progress-fill"
                                        style={{
                                          width: `${Math.max(2, Math.min(100, thisPct ?? 0))}%`,
                                        }}
                                      />
                                    </div>
                                    <span className="tabular-nums">
                                      {thisPct != null ? `${thisPct.toFixed(1)}%` : "…"}
                                      {isThisPaused
                                        ? ` · ${locale === "es" ? "En pausa" : "Paused"}`
                                        : thisSpeed ? ` · ${thisSpeed}` : ""}
                                    </span>
                                  </div>
                                )}
                            </div>

                            <div className="hf-file-size">
                              <span className="tabular-nums">{formatBytes(f.size_bytes)}</span>
                              {!meta.isMmproj && <span className={`local-model-fit ${fit.cls}`} title={locale === "es" ? "Estimación de pesos; no incluye KV cache ni memoria de ejecución." : "Weight estimate; excludes KV cache and runtime memory."}>{fit.label}</span>}
                            </div>
                            <div className="hf-file-actions">
                              {localMatch && meta.isMmproj ? (
                                <span className="local-model-fit"><Check size={14} /> {locale === "es" ? "Instalado" : "Installed"}</span>
                              ) : localMatch ? (
                                <button
                                  type="button"
                                  className={
                                    effectiveActivePath === localMatch.path
                                      ? "btn-mini active-select"
                                      : "btn-secondary"
                                  }
                                  onClick={() => selectModel(localMatch.path)}
                                >
                                  <Check size={14} />
                                  <span>
                                    {effectiveActivePath === localMatch.path
                                      ? locale === "es"
                                        ? "Activo"
                                        : "Active"
                                      : locale === "es"
                                        ? "Usar"
                                        : "Use"}
                                  </span>
                                </button>
                              ) : isThisDownloading ? (
                                <>
                                  <button
                                    type="button"
                                    className="btn-secondary"
                                    title={
                                      isThisPaused
                                        ? locale === "es" ? "Reanudar descarga" : "Resume download"
                                        : locale === "es" ? "Pausar descarga" : "Pause download"
                                    }
                                    onClick={() =>
                                      void (isThisPaused ? resumeModelDownload : pauseModelDownload)(
                                        selectedRepo,
                                        f.filename
                                      )
                                    }
                                  >
                                    {isThisPaused ? <Play size={14} /> : <Pause size={14} />}
                                    <span>
                                      {isThisPaused
                                        ? locale === "es" ? "Reanudar" : "Resume"
                                        : locale === "es" ? "Pausar" : "Pause"}
                                    </span>
                                  </button>
                                  <button
                                    type="button"
                                    className="btn-secondary"
                                    title={locale === "es" ? "Cancelar descarga" : "Cancel download"}
                                    onClick={() =>
                                      void cancelModelDownload(selectedRepo, f.filename)
                                    }
                                  >
                                    <X size={14} />
                                    <span>
                                      {locale === "es" ? "Cancelar" : "Cancel"}
                                    </span>
                                  </button>
                                </>
                              ) : (
                                <button
                                  type="button"
                                  className="btn-secondary"
                                  onClick={() =>
                                    handleDownload(selectedRepo, f)
                                  }
                                >
                                  <Download size={14} />
                                  <span>
                                    {locale === "es" ? "Descargar" : "Download"}
                                  </span>
                                </button>
                              )}
                            </div>
                          </div>
                          </Fragment>
                        );
                      })
                    )}
                  </div>
                </div>
              </div>
            </div>
          )}

          {error && <div className="hw-error">{error}</div>}
      </div>
    </>
  );

  if (embedded) {
    return (
      <div className="models-embedded-root">
        {content}
      </div>
    );
  }

  return (
    <ModalBackdrop label={locale === "es" ? "Modelos e IA" : "Models & AI"} onClose={onClose}>
      <div
        className="modal-card modal-hub"
        onClick={(e) => e.stopPropagation()}
      >
        {content}
      </div>
    </ModalBackdrop>
  );
}
