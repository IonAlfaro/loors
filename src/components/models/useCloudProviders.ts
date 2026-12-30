/** The hosted providers: their drafts, saving them and choosing one of their models. */

import { useCallback, useState } from "react";
import { invoke } from "../../lib/bridge";
import { tr, type Locale } from "../../translations/translate.ts";
import { type CloudProviderConfig } from "../../types/graph";

export function useCloudProviders({ locale, effectiveActivePath, setActiveModelPath, selectModel, setError, onNotice }: {
  locale: Locale;
  effectiveActivePath: string;
  setActiveModelPath: (path: string) => void;
  selectModel: (path: string) => void;
  setError: (error: string | null) => void;
  onNotice: (text: string) => void;
}) {
  const [cloudProviders, setCloudProviders] = useState<CloudProviderConfig[]>([]);
  const [savedCloudProviders, setSavedCloudProviders] = useState<CloudProviderConfig[]>([]);
  const [savingCloud, setSavingCloud] = useState(false);
  const [fetchingProviderId, setFetchingProviderId] = useState<string | null>(null);
  const [providerErrors, setProviderErrors] = useState<Record<string, string>>({});
  const [providerModelSearch, setProviderModelSearch] = useState<Record<string, string>>({});
  const [expandedProviderId, setExpandedProviderId] = useState<string | null>(null);
  const [showKeyIds, setShowKeyIds] = useState<Record<string, boolean>>({});

  const refreshCloudProviders = useCallback(async () => {
    try {
      const list = await invoke<CloudProviderConfig[]>("get_cloud_providers");
      setCloudProviders(list);
      setSavedCloudProviders(list);
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    }
  }, [setError]);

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

  return {
    cloudProviders,
    setCloudProviders,
    savedCloudProviders,
    savingCloud,
    fetchingProviderId,
    providerErrors,
    providerModelSearch,
    setProviderModelSearch,
    expandedProviderId,
    setExpandedProviderId,
    showKeyIds,
    setShowKeyIds,
    refreshCloudProviders,
    updateProvider,
    addCustomProvider,
    handleFetchProviderModels,
    removeProvider,
    saveCloudProviders,
    selectCloudModel,
    enabledCloudCount,
  };
}
