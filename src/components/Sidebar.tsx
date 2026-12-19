import { useCallback, useEffect, useMemo, useState } from "react";
import {
  ChevronDown,
  ChevronRight,
  Pencil,
  Plus,
  Search,
  Trash2,
  Wrench,
} from "lucide-react";
import { invoke } from "../lib/bridge";
import {
  NODE_BLUEPRINTS,
  type CustomNodeDef,
  type LoorsNodeKind,
} from "../types/graph";
import { useGraphStore } from "../store/useGraphStore";
import { getNodeDescription, getNodeLabel, useI18n, type TranslationKey } from "../i18n";
import { NodeIcon } from "./nodes/LoorsNode";
import { CustomNodeModal } from "./CustomNodeModal";
import { useContextMenu } from "./ContextMenu";

const NODE_SECTIONS: { id: string; titleKey: TranslationKey; kinds: LoorsNodeKind[] }[] = [
  {
    id: "essentials",
    titleKey: "sidebar.essentials",
    kinds: ["task_input", "trigger", "agent", "shell", "llm_judge", "loop_guard", "output"],
  },
  {
    id: "flow",
    titleKey: "sidebar.flowData",
    kinds: ["llm_dispatcher", "for_each", "json_validator", "data_transform"],
  },
  {
    id: "research",
    titleKey: "sidebar.research",
    kinds: ["verifier", "kernel", "parallel_map", "select", "research_state", "knowledge_ingest"],
  },
  {
    id: "documents",
    titleKey: "sidebar.documents",
    kinds: ["read_document", "compare_documents", "create_excel", "excel_rows", "cloud_file", "create_csv", "create_word", "create_pdf"],
  },
  {
    id: "context",
    titleKey: "sidebar.contextResources",
    kinds: ["local_model", "knowledge_rag", "memory_file", "workspace"],
  },
  {
    id: "advanced",
    titleKey: "sidebar.advanced",
    kinds: [
      "email",
      "condition",
      "human_gate",
      "git_checkpoint",
      "context_compactor",
      "http_request",
      "database",
      "notify",
      "skill",
      "mcp_server",
      "parallel_fanout",
      "swarm",
      "subgraph",
    ],
  },
];

const NODE_SEARCH_TERMS: Partial<Record<LoorsNodeKind, string>> = {
  agent: "chat prompt instrucciones",
  llm_judge: "judge review evaluación revisión aprobado reintento",
  llm_dispatcher: "router switch clasificador departamentos ramas rutas triage",
  email: "correo mail imap smtp borrador draft bandeja adjuntos",
  database: "sql sqlite base datos db consulta query tabla postgres mysql",
  compare_documents: "diff redline comparar versiones contratos documentos cambios",
  read_document: "ocr pdf docx epub leer escanear paginas",
  knowledge_rag: "rag embeddings vectores pdf docx bibliografia citas buscar",
  local_model: "modelo model gguf api proveedor",
  loop_guard: "loop bucle reintento retry iteración",
  kernel: "python jupyter notebook calculo simulacion datos pandas numpy",
  verifier: "verificar comprobar trampa infracción violation cheat tests citas baseline",
  parallel_map: "paralelo intentos variantes mapa ramas",
  select: "elegir mejor intento puntuacion",
  research_state: "cuaderno hipotesis evidencia notas investigacion",
  knowledge_ingest: "descargar paginas fuentes web ingesta pdf",
};

function normalizeNodeSearch(value: string) {
  return value.normalize("NFD").replace(/\p{Diacritic}/gu, "").toLowerCase();
}

export function Sidebar({ collapsed = false }: { collapsed?: boolean }) {
  const { locale, t } = useI18n();
  const nodes = useGraphStore((s) => s.nodes);
  const setRightPanelTab = useGraphStore((s) => s.setRightPanelTab);
  const addNodeConnected = useGraphStore((s) => s.addNodeConnected);
  const customNodes = useGraphStore((s) => s.customNodes);
  const setCustomNodes = useGraphStore((s) => s.setCustomNodes);
  const addCustomNodeToCanvas = useGraphStore((s) => s.addCustomNodeToCanvas);
  const editingCustomNode = useGraphStore((s) => s.editingCustomNode);
  const setEditingCustomNode = useGraphStore((s) => s.setEditingCustomNode);

  const contextMenu = useContextMenu();
  const [createOpen, setCreateOpen] = useState(false);
  const [filter, setFilter] = useState("");
  const [collapsedSections, setCollapsedSections] = useState<Record<string, boolean>>({
    flow: true,
    research: true,
    advanced: true,
    documents: true,
    context: true,
    custom: true,
  });

  const toggleSection = (title: string) => {
    setCollapsedSections((prev) => ({ ...prev, [title]: !prev[title] }));
  };

  const workspacePath = String(
    nodes.find((n) => n.data.kind === "task_input")?.data.config.workspace ?? "."
  );

  const refreshCustomNodes = useCallback(() => {
    invoke<CustomNodeDef[]>("list_custom_nodes", { workspace: workspacePath })
      .then(setCustomNodes)
      .catch(() => {});
  }, [workspacePath, setCustomNodes]);

  useEffect(() => {
    refreshCustomNodes();
  }, [refreshCustomNodes]);

  const handleDeleteCustom = async (e: React.MouseEvent, id: string) => {
    e.stopPropagation();
    try {
      await invoke("delete_custom_node", { id });
      refreshCustomNodes();
    } catch {
      // ignore
    }
  };

  const q = normalizeNodeSearch(filter.trim());

  const filteredCustom = useMemo(() => {
    if (!q) return customNodes;
    return customNodes.filter(
      (d) =>
        normalizeNodeSearch(d.label + " " + d.description).includes(q)
    );
  }, [customNodes, q]);

  const kindMatches = (kind: (typeof NODE_SECTIONS)[number]["kinds"][number]) => {
    if (!q) return true;
    const bp = NODE_BLUEPRINTS[kind];
    return normalizeNodeSearch([
      getNodeLabel(kind, locale), getNodeDescription(kind, locale),
      bp.label, NODE_SEARCH_TERMS[kind],
    ].join(" ")).includes(q);
  };
  const noResults = Boolean(q) && filteredCustom.length === 0
    && !NODE_SECTIONS.some((sec) => sec.kinds.some(kindMatches));

  return (
    <>
      {!collapsed && (
        <aside className="loors-sidebar">
          <div className="sidebar-search">
            <Search size={14} className="sidebar-search-icon" />
            <input
              type="text"
              placeholder={t("sidebar.searchNode")}
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
            />
          </div>

      {NODE_SECTIONS.map((sec) => {
        const matched = sec.kinds.filter(kindMatches);
        if (matched.length === 0) return null;
        const isCollapsed = !q && Boolean(collapsedSections[sec.id]);
        return (
          <div key={sec.id} className="palette-section">
            <button
              type="button"
              className="palette-section-toggle"
              onClick={() => toggleSection(sec.id)}
            >
              {isCollapsed ? <ChevronRight size={12} /> : <ChevronDown size={12} />}
              <span className="panel-title" style={{ marginBottom: 0 }}>
                {t(sec.titleKey)}
              </span>
              <span className="palette-count">{matched.length}</span>
            </button>
            {!isCollapsed && (
              <div className="palette-grid">
                {matched.map((kind) => {
                  const bp = NODE_BLUEPRINTS[kind];
                  return (
                    <button
                      key={kind}
                      type="button"
                      draggable
                      onDragStart={(e) => {
                        e.dataTransfer.setData("application/loors-node-kind", kind);
                        e.dataTransfer.setData("text/plain", getNodeLabel(kind, locale));
                        e.dataTransfer.effectAllowed = "copyMove";
                      }}
                      className="palette-tile"
                      style={{ "--tile-accent": bp.accent } as React.CSSProperties}
                      title={`${getNodeDescription(kind, locale)}\n(${locale === "es" ? "Clic: se añade tras el paso seleccionado · arrástralo al lienzo o al Arquitecto IA para que te lo explique" : "Click: added after the selected step · drag it onto the canvas, or onto the AI Architect to have it explained"})`}
                      onClick={() => {
                        addNodeConnected(kind);
                        setRightPanelTab("inspector");
                      }}
                    >
                      <span className="palette-tile-icon" aria-hidden="true">
                        <NodeIcon kind={kind} />
                      </span>
                      <span className="palette-tile-name">{getNodeLabel(kind, locale)}</span>
                    </button>
                  );
                })}
              </div>
            )}
          </div>
        );
      })}

      {noResults && (
        <p className="palette-empty" role="status">
          {locale === "es" ? `Ningún nodo coincide con “${filter.trim()}”.` : `No nodes match “${filter.trim()}”.`}
        </p>
      )}

      <div className="palette-section">
        <div className="section-head">
          <button
            type="button"
            className="palette-section-toggle"
            style={{ marginBottom: 0, width: "auto" }}
            onClick={() => toggleSection("custom")}
          >
            {!q && collapsedSections["custom"] ? (
              <ChevronRight size={12} />
            ) : (
              <ChevronDown size={12} />
            )}
            <span className="panel-title" style={{ marginBottom: 0 }}>
              {t("sidebar.customNodes")}
            </span>
          </button>
          <button
            type="button"
            className="btn-mini"
            onClick={() => {
              setEditingCustomNode(null);
              setCreateOpen(true);
            }}
          >
            <Wrench size={12} />
            <span>{t("sidebar.create")}</span>
          </button>
        </div>

        {!q && !collapsedSections["custom"] && customNodes.length === 0 && (
          <p className="palette-empty">
            {locale === "es" ? "Aún no hay nodos personalizados." : "No custom nodes yet."}
          </p>
        )}

        {!(!q && collapsedSections["custom"]) && filteredCustom.length > 0 && (
          <div className="palette-list">
            {filteredCustom.map((def) => (
              <div
                key={def.id}
                role="button"
                tabIndex={0}
                className="palette-item compact-row"
                title={def.description || `${def.runner} custom`}
                onContextMenu={(event) => contextMenu.open(event, [
                  { id: "add", icon: <Plus size={14} />, label: locale === "es" ? "Añadir al flujo" : "Add to workflow", onSelect: () => addCustomNodeToCanvas(def) },
                  {
                    id: "edit", icon: <Pencil size={14} />, label: locale === "es" ? "Editar nodo" : "Edit node",
                    onSelect: () => { setEditingCustomNode(def); setCreateOpen(true); },
                  },
                  {
                    id: "delete", icon: <Trash2 size={14} />, danger: true, separatorBefore: true,
                    label: locale === "es" ? "Eliminar nodo" : "Delete node",
                    onSelect: () => void handleDeleteCustom({ stopPropagation() {} } as React.MouseEvent, def.id),
                  },
                ])}
                onClick={() => addCustomNodeToCanvas(def)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") addCustomNodeToCanvas(def);
                }}
              >
                <span
                  className="palette-dot"
                  style={{ background: def.accent || "#f472b6" }}
                />
                <span className="palette-name u-flex-1">
                  {def.label}
                </span>
                <button
                  type="button"
                  className="icon-btn"
                  title={locale === "es" ? "Editar nodo personalizado" : "Edit custom node"}
                  aria-label={locale === "es" ? "Editar nodo personalizado" : "Edit custom node"}
                  onClick={(e) => {
                    e.stopPropagation();
                    setEditingCustomNode(def);
                    setCreateOpen(true);
                  }}
                >
                  <Pencil size={12} />
                </button>
                <button
                  type="button"
                  className="icon-btn danger"
                  title={locale === "es" ? "Eliminar nodo personalizado" : "Delete custom node"}
                  aria-label={locale === "es" ? "Eliminar nodo personalizado" : "Delete custom node"}
                  onClick={(e) => handleDeleteCustom(e, def.id)}
                >
                  <Trash2 size={12} />
                </button>
              </div>
            ))}
          </div>
        )}
      </div>
        </aside>
      )}

      {contextMenu.menu}
      <CustomNodeModal
        open={createOpen || editingCustomNode !== null}
        initialDef={editingCustomNode}
        onClose={() => {
          setCreateOpen(false);
          setEditingCustomNode(null);
        }}
        onCreated={refreshCustomNodes}
      />
    </>
  );
}
