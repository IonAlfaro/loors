/** The search on Hugging Face and the files of the repository chosen there. */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "../../lib/bridge";
import { tr, type Locale } from "../../translations/translate.ts";
import { parseGgufMetadata } from "../../types/graph";
import type { HfModelRepo, HfGgufFile, HfSortMode } from "./modelsHelpers";

export function useModelHub({ active, open, locale, setError }: { active: boolean; open: boolean; locale: Locale; setError: (error: string | null) => void }) {
  const [query, setQuery] = useState("");
  const [sortBy, setSortBy] = useState<HfSortMode>("trendingScore");
  const [repos, setRepos] = useState<HfModelRepo[]>([]);
  const [selectedRepo, setSelectedRepo] = useState<string | null>(null);
  const [ggufFiles, setGgufFiles] = useState<HfGgufFile[]>([]);
  const [quantFilter, setQuantFilter] = useState("");
  const [searching, setSearching] = useState(false);
  const [loadingFiles, setLoadingFiles] = useState(false);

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
  }, [locale, setError]);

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
    [openRepoFiles, sortBy, locale, setError]
  );

  useEffect(() => {
    if (!open) {
      autoSearched.current = false;
    } else if (active && repos.length === 0 && !autoSearched.current) {
      void runSearch(query);
    }
  }, [open, active, repos.length, query, runSearch]);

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

  return {
    query,
    setQuery,
    sortBy,
    setSortBy,
    repos,
    selectedRepo,
    ggufFiles,
    quantFilter,
    setQuantFilter,
    searching,
    loadingFiles,
    openRepoFiles,
    runSearch,
    filteredRepoFiles,
    hfFileGroups,
  };
}
