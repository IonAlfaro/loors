/** The node palette: search, categories and custom nodes. */

import { StudioPalette } from "./StudioPalette";
import { PaletteTile } from "./PaletteTile";
import { PaletteSection } from "./PaletteSection";
import { useCallback, useEffect, useId, useMemo, useRef, useState, type FocusEvent, type PointerEvent } from "react";
import { createPortal } from "react-dom";
import {
  ChevronDown,
  ChevronRight,
  Pencil,
  Plus,
  Trash2,
  Wrench,
} from "lucide-react";
import { invoke } from "../lib/bridge";
import { CONNECTED_ACCOUNTS_ENABLED } from "../lib/experimentalFeatures";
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
import { tr } from "../translations/translate.ts";

const NODE_SECTIONS: { id: string; titleKey: TranslationKey; kinds: LoorsNodeKind[] }[] = [
  {
    id: "receive",
    titleKey: "sidebar.receive",
    kinds: ["task_input", "trigger"],
  },
  {
    id: "read",
    titleKey: "sidebar.read",
    kinds: ["read_document", "compare_documents", "knowledge_rag", "json_validator", "data_transform"],
  },
  {
    id: "decide",
    titleKey: "sidebar.decide",
    kinds: ["agent", "condition", "llm_judge", "llm_dispatcher"],
  },
  {
    id: "approve",
    titleKey: "sidebar.approve",
    kinds: ["human_gate"],
  },
  {
    id: "send",
    titleKey: "sidebar.send",
    kinds: ["email", "notify", "create_excel", "excel_rows", "cloud_file", "create_csv", "create_word", "create_pdf", "output"],
  },
  {
    id: "technical",
    titleKey: "sidebar.technical",
    kinds: ["local_model", "shell", "loop_guard", "for_each", "parallel_map", "select", "parallel_fanout", "swarm", "subgraph", "verifier", "kernel", "research_state", "knowledge_ingest", "memory_file", "workspace", "context_compactor", "git_checkpoint", "http_request", "database", "skill", "mcp_server"],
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

function usePaletteHint(collapsed: boolean) {
  const id = useId();
  const timer = useRef<number | undefined>(undefined);
  const [hint, setHint] = useState<{ key: string; text: string; left: number; width: number; top?: number; bottom?: number } | null>(null);
  const dismiss = useCallback(() => {
    window.clearTimeout(timer.current);
    setHint(null);
  }, []);

  useEffect(() => {
    if (collapsed) dismiss();
    window.addEventListener("blur", dismiss);
    window.addEventListener("resize", dismiss);
    return () => {
      window.clearTimeout(timer.current);
      window.removeEventListener("blur", dismiss);
      window.removeEventListener("resize", dismiss);
    };
  }, [collapsed, dismiss]);

  const target = (key: string, text: string) => {
    const show = (anchor: HTMLElement, delay: number) => {
      dismiss();
      timer.current = window.setTimeout(() => {
        const palette = anchor.closest(".loors-sidebar")?.getBoundingClientRect();
        if (!palette?.width || !anchor.matches(":hover, :focus-visible")) return;
        const row = anchor.getBoundingClientRect();
        const above = row.bottom + 140 > window.innerHeight && row.top > 140;
        setHint({
          key, text, left: palette.left + 8, width: palette.width - 16,
          ...(above ? { bottom: window.innerHeight - row.top + 4 } : { top: row.bottom + 4 }),
        });
      }, delay);
    };
    return {
      "aria-describedby": hint?.key === key ? id : undefined,
      onPointerEnter: (event: PointerEvent<HTMLElement>) => {
        if (event.pointerType === "mouse") show(event.currentTarget, 450);
      },
      onPointerLeave: dismiss,
      onFocus: (event: FocusEvent<HTMLElement>) => {
        if (event.currentTarget.matches(":focus-visible")) show(event.currentTarget, 0);
      },
      onBlur: dismiss,
    };
  };

  return {
    target,
    dismiss,
    tooltip: hint && !collapsed && createPortal(
      <div role="tooltip" id={id} className="palette-hint"
        style={{ left: hint.left, width: hint.width, top: hint.top, bottom: hint.bottom }}>
        {hint.text}
      </div>,
      document.body,
    ),
  };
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
  const paletteHint = usePaletteHint(collapsed);
  const [createOpen, setCreateOpen] = useState(false);
  const [filter, setFilter] = useState("");
  const [collapsedSections, setCollapsedSections] = useState<Record<string, boolean>>({
    technical: true,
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
    if (!CONNECTED_ACCOUNTS_ENABLED && kind === "cloud_file") return false;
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
        <StudioPalette filter={filter} onFilter={setFilter} placeholder={t("sidebar.searchNode")}
          onScroll={paletteHint.dismiss} onPointerDownCapture={paletteHint.dismiss}
          onKeyDown={(event) => { if (event.key === "Escape") paletteHint.dismiss(); }}>
      {NODE_SECTIONS.map((sec) => {
        const matched = sec.kinds.filter(kindMatches);
        if (matched.length === 0) return null;
        return (
          <PaletteSection key={sec.id} title={t(sec.titleKey)} count={matched.length} forceOpen={Boolean(q)}
            collapsed={Boolean(collapsedSections[sec.id])} onToggle={() => toggleSection(sec.id)}>
                {matched.map((kind) => {
                  const bp = NODE_BLUEPRINTS[kind];
                  return (
                    <PaletteTile
                      key={kind}
                      type="button"
                      draggable
                      onDragStart={(e) => {
                        e.dataTransfer.setData("application/loors-node-kind", kind);
                        e.dataTransfer.setData("text/plain", getNodeLabel(kind, locale));
                        e.dataTransfer.effectAllowed = "copyMove";
                      }}
                      style={{ "--tile-accent": bp.accent } as React.CSSProperties}
                      {...paletteHint.target(kind, `${getNodeDescription(kind, locale)}\n${tr(locale, "Click: added after the selected step · drag it onto the canvas, or onto the AI Architect to have it explained")}`)}
                      onClick={() => {
                        addNodeConnected(kind);
                        setRightPanelTab("inspector");
                      }}
                      icon={<NodeIcon kind={kind} />}
                      label={getNodeLabel(kind, locale)}
                    />
                  );
                })}
          </PaletteSection>
        );
      })}

      {noResults && (
        <p className="palette-empty" role="status">
          {tr(locale, "No nodes match “{filter}”.", { filter: filter.trim() })}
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
            {tr(locale, "No custom nodes yet.")}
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
                {...paletteHint.target(`custom-${def.id}`, def.description || tr(locale, "Custom node ({runner})", { runner: def.runner }))}
                onContextMenu={(event) => contextMenu.open(event, [
                  { id: "add", icon: <Plus size={14} />, label: tr(locale, "Add to workflow"), onSelect: () => addCustomNodeToCanvas(def) },
                  {
                    id: "edit", icon: <Pencil size={14} />, label: tr(locale, "Edit node"),
                    onSelect: () => { setEditingCustomNode(def); setCreateOpen(true); },
                  },
                  {
                    id: "delete", icon: <Trash2 size={14} />, danger: true, separatorBefore: true,
                    label: tr(locale, "Delete node"),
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
                  title={tr(locale, "Edit custom node")}
                  aria-label={tr(locale, "Edit custom node")}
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
                  title={tr(locale, "Delete custom node")}
                  aria-label={tr(locale, "Delete custom node")}
                  onClick={(e) => handleDeleteCustom(e, def.id)}
                >
                  <Trash2 size={12} />
                </button>
              </div>
            ))}
          </div>
        )}
      </div>
        </StudioPalette>
      )}

      {paletteHint.tooltip}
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
