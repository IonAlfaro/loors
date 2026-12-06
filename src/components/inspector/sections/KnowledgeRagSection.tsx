

import { VarInserter, WorkspaceField } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function KnowledgeRagSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, updateNodeConfig, scannedModels, cloudProviders, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Knowledge mode", "Modo de conocimiento")}</span>
              <select
                value={cfg.mode === "semantic" ? "rag" : String(cfg.mode ?? "hybrid")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { mode: e.target.value })
                }
              >
                <option value="hybrid">{L("Hybrid — Knowledge Tree + BM25 / Vector RRF", "Híbrido — Árbol + RAG BM25 / Vectorial RRF")}</option>
                <option value="tree">{L("Knowledge Tree only (compact Repo Map)", "Solo Árbol de Conocimiento (Repo Map compacto)")}</option>
                <option value="rag">{L("Relevant excerpts only (optional embeddings)", "Solo fragmentos relevantes (embeddings opcionales)")}</option>
                <option value="external">{L("Company search service (Meilisearch, Qdrant, OpenSearch)", "Servicio de búsqueda de la empresa (Meilisearch, Qdrant, OpenSearch)")}</option>
              </select>
            </label>
            {cfg.mode === "external" && (
              <label className="field">
                <span>{L("Collection (declared by the administrator)", "Colección (la declara el administrador)")}</span>
                <input
                  type="text"
                  placeholder="policies"
                  value={String(cfg.collection ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { collection: e.target.value })}
                />
                <small>{L("Defined in rag-collections.json in the data folder; only people it lists can query it. The query template, top results and max characters below apply; the local settings do not.", "Se define en rag-collections.json de la carpeta de datos; solo la consultan las personas que figuran en ella. Valen la plantilla de consulta, los resultados y los caracteres máximos de abajo; los ajustes locales no.")}</small>
              </label>
            )}
            <label className="field">
              <span>{L("Embedding model (optional, for dense vector RRF)", "Modelo de Embeddings (opcional, para vectores densos)")}</span>
              <select
                value={String(cfg.embeddingModel ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { embeddingModel: e.target.value })
                }
              >
                <option value="">{L("None — Local BM25 + Fuzzy N-Gram (zero setup)", "Ninguno — BM25 + N-Gramas local (sin modelo extra)")}</option>
                {cloudProviders
                  .filter((p) => p.enabled && p.kind !== "anthropic" && p.models.length > 0)
                  .map((p) => (
                    <optgroup key={p.id} label={`API · ${p.name}`}>
                      {p.models.map((mid) => {
                        const uri = `cloud::${p.id}::${mid}`;
                        return (
                          <option key={uri} value={uri}>
                            {mid} ({p.name.split(" ")[0]})
                          </option>
                        );
                      })}
                    </optgroup>
                  ))}
                {(scannedModels ?? []).map((m) => (
                  <option key={m.path} value={m.path}>
                    {m.name} ({(m.size_mb / 1024).toFixed(1)} GB)
                  </option>
                ))}
                {String(cfg.embeddingModel ?? "").trim() &&
                  !(scannedModels ?? []).some((m) => m.path === String(cfg.embeddingModel ?? "")) &&
                  !cloudProviders.some((p) =>
                    p.enabled && p.models.some((mid) => `cloud::${p.id}::${mid}` === String(cfg.embeddingModel ?? ""))
                  ) && (
                    <option value={String(cfg.embeddingModel ?? "")}>
                      {String(cfg.embeddingModel ?? "")}
                    </option>
                  )}
              </select>
              <input
                type="text"
                style={{ marginTop: 4 }}
                placeholder={L("Or type embedding ID: cloud::openai::text-embedding-3-small", "O escribe ID directo: cloud::openai::text-embedding-3-small")}
                value={String(cfg.embeddingModel ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { embeddingModel: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Subfolder to index (optional)", "Subcarpeta a indexar (opcional)")}</span>
              <input
                type="text"
                placeholder={L("Empty = full workspace | e.g. docs or src/core", "Vacío = todo el workspace | Ej: docs o src/core")}
                value={String(cfg.subpath ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { subpath: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("RAG query (for RAG / Hybrid mode)", "Consulta RAG (para modo RAG / Híbrido)")}</span>
              <textarea
                rows={3}
                value={String(cfg.queryTemplate ?? "{{current_prompt}}")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { queryTemplate: e.target.value })
                }
              />
              <VarInserter
                onInsert={(tok) =>
                  updateNodeConfig(node.id, {
                    queryTemplate: `${String(cfg.queryTemplate ?? "")} ${tok}`.trim(),
                  })
                }
              />
            </label>
            <div style={{ display: "flex", gap: 8 }}>
              <label className="field u-flex-1">
                <span>{L("Top-K chunks", "Top-K fragmentos")}</span>
                <input
                  type="number"
                  min="1"
                  max="20"
                  value={Number(cfg.topK ?? 5)}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { topK: Number(e.target.value) })
                  }
                />
              </label>
              <label className="field u-flex-1">
                <span>{L("Budget (chars)", "Presupuesto (chars)")}</span>
                <input
                  type="number"
                  min="500"
                  max="32000"
                  step="500"
                  value={Number(cfg.maxChars ?? 6000)}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { maxChars: Number(e.target.value) })
                  }
                />
              </label>
            </div>
            <WorkspaceField
              label={L("Workspace override (optional, multi-project)", "Workspace override (opcional, multi-proyecto)")}
              value={String(cfg.workspace ?? "")}
              placeholder={L("Empty = inherit from Task Input", "Vacío = heredar de Task Input")}
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
            <label className="check-inline">
              <input
                type="checkbox"
                checked={cfg.inlineExec === true}
                onChange={(e) =>
                  updateNodeConfig(node.id, { inlineExec: e.target.checked })
                }
              />
              <span>{L("Use as inline step (show exec ports)", "Usar como paso en línea (mostrar puertos exec)")}</span>
            </label>
            <div className="hw-note">
              {locale === "es" ? (
                <>
                  Úsalo en línea (<code>exec → exec</code>) para rellenar{" "}
                  <code>{"{{rag_context}}"}</code> o conéctalo al puerto{" "}
                  <code>knowledge</code> de un Agent para darle las herramientas{" "}
                  <code>search_knowledge</code> y <code>knowledge_tree</code> bajo demanda.
                </>
              ) : (
                <>
                  Use inline (<code>exec → exec</code>) to populate{" "}
                  <code>{"{{rag_context}}"}</code>, or connect it to an Agent&apos;s{" "}
                  <code>knowledge</code> port to provide on-demand{" "}
                  <code>search_knowledge</code> and <code>knowledge_tree</code> tools.
                </>
              )}
            </div>
          </>
    </>
  );
}
