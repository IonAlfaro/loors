/** The answer of the Workflow Designer while it is being written. */

import { RefreshCw, Sparkles } from "lucide-react";
import { MarkdownContent, ModelLoadInlineBar, ThinkingDisclosure, ToolCallGroup } from "../ChatActivity";
import type { ArchitectChatState } from "./useArchitectChatState";

export function ArchitectPending({ s }: { s: ArchitectChatState }) {
  const {
    activeTabId,
    modelLoadProgress,
    sending,
    sendingTabId,
    streamThinking,
    streamContent,
    streamTools,
    setExpandedThinking,
    expandedTools,
    setExpandedTools,
    L,
    streamThinkOpen,
  } = s;
  return (
    <>
        {sending && sendingTabId.current === activeTabId && (
          <div className="chat-bubble role-assistant">
            <div className="chat-role">
              <span className="architect-avatar" aria-hidden="true"><Sparkles size={12} /></span>
              {L("Designer")}
            </div>
            {streamThinking && (
              <ThinkingDisclosure
                text={streamThinking}
                isStreaming={!streamContent}
                open={streamThinkOpen}
                onToggle={() =>
                  setExpandedThinking((p) => ({
                    ...p,
                    __stream__: !streamThinkOpen,
                  }))
                }
              />
            )}
            {streamTools.length > 0 && (
              <ToolCallGroup
                calls={streamTools}
                expandedTools={expandedTools}
                onToggleTool={(id, next) =>
                  setExpandedTools((p) => ({ ...p, [id]: next }))
                }
              />
            )}
            {streamContent ? (
              <div className="chat-content">
                <MarkdownContent text={streamContent} />
              </div>
            ) : (
              !streamThinking &&
              streamTools.length === 0 && (
                modelLoadProgress &&
                (modelLoadProgress.stage === "unloading" ||
                  modelLoadProgress.stage === "starting" ||
                  modelLoadProgress.stage === "loading") ? (
                  <ModelLoadInlineBar progress={modelLoadProgress} />
                ) : (
                  <div className="agent-typing-hint">
                    <RefreshCw size={12} className="spin" />
                    <span>{L("Thinking…")}</span>
                  </div>
                )
              )
            )}
          </div>
        )}

    </>
  );
}
