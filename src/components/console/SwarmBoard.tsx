/** The board of an agent team: who is working and the messages between them. */

import type { Dispatch, SetStateAction } from "react";
import type { GraphStoreState } from "../../store/useGraphStore";
import type { Translate } from "../../translations/translate.ts";

export function SwarmBoard({ agents, messages, filter, setFilter, L }: {
  agents: GraphStoreState["swarmAgents"];
  messages: GraphStoreState["swarmMessages"];
  /** The agent whose messages are shown, or "all". */
  filter: string;
  setFilter: Dispatch<SetStateAction<string>>;
  L: Translate;
}) {
  const agentsList = Object.values(agents);
  const workingCount = agentsList.filter((a) => a.status === "working").length;
  const queuedCount = agentsList.filter((a) => a.status === "queued").length;
  const doneCount = agentsList.filter((a) => a.status === "done").length;
  const filteredMsgs =
    filter === "all"
      ? messages
      : messages.filter(
          (m) =>
            m.from === filter ||
            m.mentions.includes(filter)
        );
  if (agentsList.length === 0 && messages.length === 0) {
    return (
      <div className="console-empty">
        {L("Run a workflow with an Agent Team node to watch the live roster and @mention message board here.")}
      </div>
    );
  }
  return (
    <div className="swarm-console-wrap">
      {agentsList.length > 0 && (
        <div className="swarm-console-roster">
          <button
            type="button"
            className={`swarm-agent-pill ${filter === "all" ? "is-selected" : ""}`}
            onClick={() => setFilter("all")}
          >
            <span>
              {L("All")} ({messages.length})
              {agentsList.length > 1 &&
                ` · ${workingCount}W / ${queuedCount}Q / ${doneCount}D`}
            </span>
          </button>
          {agentsList.map((ag) => (
            <button
              key={`${ag.nodeId}-${ag.agentId}`}
              type="button"
              className={`swarm-agent-pill is-${ag.status} ${
                filter === ag.agentId ? "is-selected" : ""
              }`}
              title={`${ag.agentName} (${ag.role}): ${ag.summary}`}
              onClick={() =>
                setFilter((prev) =>
                  prev === ag.agentId ? "all" : ag.agentId
                )
              }
            >
              <span className="swarm-roster-dot" />
              <strong>@{ag.agentId}</strong>
              <span className="swarm-agent-pill-sub truncate-text">
                {ag.summary || ag.status}
              </span>
            </button>
          ))}
        </div>
      )}
      <div className="swarm-board-feed">
        {filteredMsgs.length === 0 ? (
          <div className="console-empty">
            {L("No board messages yet.")}
          </div>
        ) : (
          filteredMsgs.map((msg) => (
            <div key={msg.id} className="swarm-board-msg">
              <div className="swarm-board-msg-head">
                <span className="swarm-board-seq">#{msg.seq}</span>
                <span className="swarm-board-from">@{msg.from}</span>
                {msg.mentions.length > 0 && (
                  <span className="swarm-board-mentions">
                    → {msg.mentions.map((m) => `@${m}`).join(" ")}
                  </span>
                )}
                <span className="swarm-board-time">{msg.timestamp}</span>
              </div>
              <div className="swarm-board-content">{msg.content}</div>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
