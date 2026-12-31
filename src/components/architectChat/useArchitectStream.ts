/** The answer of the architect as it arrives. */

import { useEffect, useRef, useState } from "react";
import { listen } from "../../lib/bridge";
import type { ActivityToolItem } from "../ChatActivity";
import type { ArchitectStreamEvent } from "./useArchitectChatState";

export function useArchitectStream() {
  const [streamThinking, setStreamThinking] = useState("");
  const [streamContent, setStreamContent] = useState("");
  const [streamTools, setStreamTools] = useState<ActivityToolItem[]>([]);
  const streamThinkingRef = useRef("");
  const streamToolsRef = useRef<ActivityToolItem[]>([]);
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    listen<ArchitectStreamEvent>("loors://architect-event", (ev) => {
      if (cancelled) return;
      const p = ev.payload;
      if (p.type === "token") {
        if (p.is_thinking) {
          streamThinkingRef.current += p.token;
          setStreamThinking(streamThinkingRef.current);
        } else {
          setStreamContent((prev) => prev + p.token);
        }
      } else if (p.type === "tool_started") {
        const nextTool: ActivityToolItem = {
          id: p.id,
          name: p.name,
          argsJson: p.args_json,
          status: "running",
        };
        streamToolsRef.current = [...streamToolsRef.current, nextTool];
        setStreamTools(streamToolsRef.current);
      } else if (p.type === "tool_finished") {
        streamToolsRef.current = streamToolsRef.current.map((t) =>
          t.id === p.id
            ? {
                ...t,
                status: p.status,
                outputPreview: p.output_preview,
                durationMs: p.duration_ms,
              }
            : t
        );
        setStreamTools(streamToolsRef.current);
      }
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, []);

  return {
    streamContent,
    streamThinking,
    streamTools,
    streamThinkingRef,
    streamToolsRef,
    setStreamThinking,
    setStreamContent,
    setStreamTools,
  };
}
