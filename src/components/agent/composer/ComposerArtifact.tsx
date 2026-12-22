import { Check, ChevronRight, Copy, FileText, X } from "lucide-react";
import { MarkdownContent } from "../../ChatActivity";
import { Reveal } from "../../../lib/motion";
import { saveAgentAuxMap } from "../agentHelpers";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";

export function ComposerArtifact({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const {
    locale,
    activeArtifact,
    setActiveArtifact,
    artifactExpanded,
    setArtifactExpanded,
    session,
    copiedId,
    artifactsBySession,
    copyText,
  } = ctx;
  return (
    <Reveal open={Boolean(activeArtifact)} appear>
            {activeArtifact && (
              <div className={`agent-artifact-card ${artifactExpanded ? "expanded" : ""}`}>
                <div className="agent-artifact-head">
                  <button
                    type="button"
                    className="agent-artifact-toggle"
                    title={activeArtifact.path || activeArtifact.title}
                    onClick={() => setArtifactExpanded((v) => !v)}
                  >
                    <span className={`chev${artifactExpanded ? " is-down" : ""}`}><ChevronRight size={14} className="agent-artifact-chev" /></span>
                    <FileText size={14} className="agent-artifact-icon" />
                    <span className="agent-artifact-title truncate-text">
                      {activeArtifact.title}
                    </span>
                    <span className="agent-artifact-badge">
                      {activeArtifact.kind === "markdown" ? "MD" : activeArtifact.kind}
                    </span>
                  </button>
                  <div className="agent-artifact-actions">
                    <button
                      type="button"
                      className="agent-artifact-btn"
                      title={
                        copiedId === "artifact-copy"
                          ? locale === "es"
                            ? "¡Copiado!"
                            : "Copied!"
                          : locale === "es"
                            ? "Copiar contenido"
                            : "Copy content"
                      }
                      onClick={() => copyText("artifact-copy", activeArtifact.content)}
                    >
                      {copiedId === "artifact-copy" ? (
                        <>
                          <Check size={12} className="u-success" />
                          <span>{locale === "es" ? "Copiado" : "Copied"}</span>
                        </>
                      ) : (
                        <>
                          <Copy size={12} />
                          <span>{locale === "es" ? "Copiar" : "Copy"}</span>
                        </>
                      )}
                    </button>
                    <button
                      type="button"
                      className="agent-artifact-close"
                      title={locale === "es" ? "Cerrar artefacto" : "Dismiss artifact"}
                      onClick={() => { artifactsBySession.current.delete(session.id); saveAgentAuxMap("loors_agent_artifacts_v1", artifactsBySession.current); setActiveArtifact(null); }}
                    >
                      <X size={14} />
                    </button>
                  </div>
                </div>
                <Reveal open={artifactExpanded} appear>
                  <div className="agent-artifact-body">
                    {activeArtifact.kind === "html" ? (
                      <iframe
                        title={activeArtifact.title}
                        sandbox="allow-scripts"
                        srcDoc={activeArtifact.content}
                        className="agent-artifact-iframe"
                      />
                    ) : (
                      <div className="agent-artifact-md">
                        <MarkdownContent text={activeArtifact.content} />
                      </div>
                    )}
                  </div>
                </Reveal>
              </div>
            )}
    </Reveal>
  );
}
