import { Check, Sparkles, Undo2, Wand2 } from "lucide-react";
import { summarizeGraphPatch } from "../../types/graph";
import { MarkdownContent, ThinkingDisclosure, ToolCallGroup } from "../ChatActivity";
import type { ArchitectChatState } from "./useArchitectChatState";
import { getAttachTag } from "./useArchitectChatState";
import { ProposalNextSteps } from "./ProposalNextSteps";

export function ArchitectMessages({ s }: { s: ArchitectChatState }) {
  const {
    locale,
    nodes,
    messages,
    expandedThinking,
    setExpandedThinking,
    expandedTools,
    setExpandedTools,
    applyProposal,
    L,
  } = s;
  return (
    <>
        {messages.map((m) => {
          const thinkOpen = expandedThinking[m.id] ?? false;
          return (
            <div key={m.id} className={`chat-bubble role-${m.role}`}>
              {m.role !== "user" && (
                <div className="chat-role">
                  <span className="architect-avatar" aria-hidden="true"><Sparkles size={12} /></span>
                  {L("Designer", "Diseñador")}
                </div>
              )}
              {m.attachments && m.attachments.length > 0 && (
                <div className="user-msg-attachments" style={{ marginBottom: 6 }}>
                  {m.attachments.map((att) => {
                    const badge = getAttachTag(att);
                    const name = att.split(/[\\/]/).pop() ?? att;
                    return (
                      <span key={att} className="attachment-chip sent" title={att}>
                        <span className={`attachment-ext-badge ${badge.cls}`}>
                          {badge.tag}
                        </span>
                        <span className="truncate-text" style={{ maxWidth: 150 }}>
                          {name}
                        </span>
                      </span>
                    );
                  })}
                </div>
              )}
              {m.thinking && (
                <ThinkingDisclosure
                  text={m.thinking}
                  isStreaming={false}
                  open={thinkOpen}
                  onToggle={() =>
                    setExpandedThinking((p) => ({ ...p, [m.id]: !thinkOpen }))
                  }
                />
              )}
              {m.toolCalls && m.toolCalls.length > 0 && (
                <ToolCallGroup
                  calls={m.toolCalls}
                  expandedTools={expandedTools}
                  onToggleTool={(id, next) =>
                    setExpandedTools((p) => ({ ...p, [id]: next }))
                  }
                />
              )}
              {m.content && (
                <div className="chat-content">
                  {m.role === "assistant" ? (
                    <MarkdownContent text={m.content} />
                  ) : (
                    m.content
                  )}
                </div>
              )}
              {m.patch && (
                <div className="architect-patch-card">
                  <div className="architect-patch-head">
                    <Wand2 size={14} aria-hidden="true" />
                    {L("Proposed changes", "Cambios propuestos")}
                  </div>
                  {m.patch.summary && (
                    <div className="architect-patch-summary">{m.patch.summary}</div>
                  )}
                  <ul className="architect-patch-list">
                    {m.patch.updateNodes?.map((u) => {
                      const existing = nodes.find((n) => n.id === u.id);
                      const cfgKeys = Object.keys({
                        ...(u.data?.config ?? {}),
                        ...(u.config ?? {}),
                      });
                      const label = existing?.data.title || u.id;
                      return (
                        <li key={`upd-${u.id}`}>
                          <span className="patch-tag patch-upd">~</span>
                          <strong>{label}</strong>
                          <span className="patch-meta">
                            ({u.id})
                            {cfgKeys.length > 0 ? ` · ${cfgKeys.join(", ")}` : ""}
                          </span>
                        </li>
                      );
                    })}
                    {m.patch.addNodes?.map((n) => (
                      <li key={`add-${n.id}`}>
                        <span className="patch-tag patch-add">+</span>
                        <strong>{n.data?.title || n.id}</strong>
                        <span className="patch-meta">
                          ({n.data?.kind})
                        </span>
                      </li>
                    ))}
                    {m.patch.removeNodes?.map((id) => {
                      const existing = nodes.find((n) => n.id === id);
                      return (
                        <li key={`rem-${id}`}>
                          <span className="patch-tag patch-rem">-</span>
                          <strong>{existing?.data.title || id}</strong>
                          <span className="patch-meta">({id})</span>
                        </li>
                      );
                    })}
                    {((m.patch.addEdges?.length ?? 0) > 0 ||
                      (m.patch.removeEdges?.length ?? 0) > 0) && (
                      <li>
                        <span className="patch-tag patch-edge">⇄</span>
                        <span>
                          {locale === "es" ? "Conexiones" : "Edges"}:{" "}
                          {(m.patch.addEdges?.length ?? 0) > 0
                            ? `+${m.patch.addEdges!.length}`
                            : ""}
                          {(m.patch.addEdges?.length ?? 0) > 0 &&
                          (m.patch.removeEdges?.length ?? 0) > 0
                            ? " / "
                            : ""}
                          {(m.patch.removeEdges?.length ?? 0) > 0
                            ? `-${m.patch.removeEdges!.length}`
                            : ""}
                        </span>
                      </li>
                    )}
                  </ul>

                  <div className="architect-patch-actions">
                    <button
                      type="button"
                      className="btn-primary apply-graph-btn"
                      onClick={() => applyProposal(m)}
                      disabled={Boolean(m.applied)}
                    >
                      {m.applied ? <Check size={14} /> : <Wand2 size={14} />}
                      <span>
                        {m.applied
                          ? locale === "es"
                            ? `Aplicado (${summarizeGraphPatch(m.patch, "es")})`
                            : `Applied (${summarizeGraphPatch(m.patch, "en")})`
                          : locale === "es"
                            ? `Aplicar cambios (${summarizeGraphPatch(m.patch, "es")})`
                            : `Apply patch (${summarizeGraphPatch(m.patch, "en")})`}
                      </span>
                    </button>
                    {m.applied && (
                      <button
                        type="button"
                        className="btn-secondary architect-undo-btn"
                        title={locale === "es" ? "Deshacer este parche" : "Undo this patch"}
                        onClick={() => applyProposal(m, true)}
                      >
                        <Undo2 size={14} />
                        <span>{locale === "es" ? "Deshacer" : "Undo"}</span>
                      </button>
                    )}
                  </div>

                  {m.applied && <ProposalNextSteps />}

                  {m.rawActionJson && (
                    <details className="architect-json-details">
                      <summary>
                        {locale === "es" ? "Ver JSON del parche" : "View patch JSON"}
                      </summary>
                      <pre>{m.rawActionJson}</pre>
                    </details>
                  )}
                </div>
              )}
              {m.workflow && (
                <div className="architect-patch-card">
                  <div className="architect-patch-head">
                    <Wand2 size={14} aria-hidden="true" />
                    {L("Proposed workflow", "Flujo de trabajo propuesto")}
                  </div>
                  <div className="architect-patch-summary">
                    <strong>{m.workflow.name}</strong> · {m.workflow.nodes.length} {L("nodes", "nodos")}
                  </div>
                  <div className="architect-patch-actions">
                    <button
                      type="button"
                      className="btn-primary apply-graph-btn"
                      onClick={() => applyProposal(m)}
                      disabled={Boolean(m.applied)}
                    >
                      {m.applied ? <Check size={14} /> : <Wand2 size={14} />}
                      <span>
                        {m.applied ? L("Applied to canvas", "Aplicado al lienzo") : L("Apply to canvas", "Aplicar al lienzo")}
                      </span>
                    </button>
                    {m.applied && (
                      <button
                        type="button"
                        className="btn-secondary architect-undo-btn"
                        title={locale === "es" ? "Restaurar flujo de trabajo anterior" : "Restore previous workflow"}
                        onClick={() => applyProposal(m, true)}
                      >
                        <Undo2 size={14} />
                        <span>{locale === "es" ? "Deshacer" : "Undo"}</span>
                      </button>
                    )}
                  </div>
                  {m.applied && <ProposalNextSteps />}

                  {m.rawActionJson && (
                    <details className="architect-json-details">
                      <summary>
                        {locale === "es" ? "Ver JSON completo" : "View full JSON"}
                      </summary>
                      <pre>{m.rawActionJson}</pre>
                    </details>
                  )}
                </div>
              )}
            </div>
          );
        })}

    </>
  );
}
