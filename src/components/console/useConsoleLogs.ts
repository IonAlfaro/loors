/** Which log lines the console shows, and whether it follows the newest one. */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { GraphStoreState } from "../../store/useGraphStore";

export function useConsoleLogs({
  logs,
  consoleOpen,
  tab,
}: {
  logs: GraphStoreState["logs"];
  consoleOpen: boolean;
  tab: "logs" | "diff" | "swarm" | "history";
}) {
  const [iterFilter, setIterFilter] = useState<number | "all">("all");
  const [autoScroll, setAutoScroll] = useState(true);
  const bodyRef = useRef<HTMLDivElement>(null);
  const lastScrollTopRef = useRef<number>(0);
  const programmaticScrollRef = useRef<boolean>(false);

  const iterations = useMemo(() => {
    const set = new Set<number>();
    for (const l of logs) set.add(l.iteration);
    return Array.from(set).sort((a, b) => a - b);
  }, [logs]);

  const [logQuery, setLogQuery] = useState("");
  const [streamFilter, setStreamFilter] = useState("all");
  const iteration = iterFilter !== "all" && iterations.includes(iterFilter) ? iterFilter : "all";
  const filteredLogs = useMemo(() => {
    const query = logQuery.trim().toLowerCase();
    return logs.filter(entry =>
      (iteration === "all" || entry.iteration === iteration) &&
      (streamFilter === "all" || streamFilter === entry.stream) &&
      (!query || entry.text.toLowerCase().includes(query) || entry.nodeTitle.toLowerCase().includes(query))
    );
  }, [logs, iteration, streamFilter, logQuery]);

  const lastLogLen = filteredLogs.length > 0 ? filteredLogs[filteredLogs.length - 1].text.length : 0;

  const scrollToBottom = useCallback(() => {
    const el = bodyRef.current;
    if (!el) return;
    programmaticScrollRef.current = true;
    el.scrollTop = el.scrollHeight;
    lastScrollTopRef.current = el.scrollTop;
    window.requestAnimationFrame(() => {
      programmaticScrollRef.current = false;
    });
  }, []);

  useEffect(() => {
    if (!consoleOpen || tab !== "logs" || !autoScroll) return;
    scrollToBottom();
  }, [filteredLogs, lastLogLen, consoleOpen, tab, autoScroll, scrollToBottom]);

  const handleScroll = () => {
    const el = bodyRef.current;
    if (!el || el.scrollHeight <= el.clientHeight + 8) return;
    const prevTop = lastScrollTopRef.current;
    const curTop = el.scrollTop;
    lastScrollTopRef.current = curTop;

    if (programmaticScrollRef.current) return;

    const distFromBottom = el.scrollHeight - curTop - el.clientHeight;
    // Only pause auto-scroll when the user genuinely scrolls UP (never when new log lines grow scrollHeight)
    if (curTop < prevTop - 4 && distFromBottom > 24 && autoScroll) {
      setAutoScroll(false);
    } else if (distFromBottom < 12 && !autoScroll) {
      // Re-engage auto-scroll automatically when the user scrolls back to the bottom
      setAutoScroll(true);
    }
  };

  return {
    iterations,
    iteration,
    setIterFilter,
    autoScroll,
    setAutoScroll,
    scrollToBottom,
    logQuery,
    streamFilter,
    setLogQuery,
    setStreamFilter,
    filteredLogs,
    bodyRef,
    handleScroll,
  };
}
