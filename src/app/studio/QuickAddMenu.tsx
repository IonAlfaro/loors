/** The menu that adds a node where you double-click or after another node. */

import { getNodeDescription, getNodeLabel } from "../../i18n";
import { tr } from "../../translations/translate.ts";
import { type LoorsNodeKind, NODE_BLUEPRINTS } from "../../types/graph";
import type { StudioCtx } from "../useStudioState";

export function QuickAddMenu({ ctx, quickAdd }: { ctx: StudioCtx; quickAdd: NonNullable<StudioCtx["quickAdd"]> }) {
  const { locale, addNodeConnected, addNode, setRightPanelTab, setQuickAdd, sidebarCollapsed } = ctx;

  const quickAddQuery = quickAdd?.query.trim().toLowerCase() ?? "";
  const quickAddKinds = quickAdd
    ? (Object.keys(NODE_BLUEPRINTS) as LoorsNodeKind[])
        .filter((kind) => kind !== "custom")
        .filter((kind) => [getNodeLabel(kind, locale), getNodeDescription(kind, locale), NODE_BLUEPRINTS[kind].label]
          .some((text) => text.toLowerCase().includes(quickAddQuery)))
        // A name that matches comes before a description that mentions it.
        .sort((a, b) => Number(getNodeLabel(b, locale).toLowerCase().includes(quickAddQuery))
          - Number(getNodeLabel(a, locale).toLowerCase().includes(quickAddQuery)))
        .slice(0, 8)
    : [];
  const addQuickly = (kind: LoorsNodeKind) => {
    if (!quickAdd) return;
    if (quickAdd.fromNodeId) addNodeConnected(kind, quickAdd.fromNodeId);
    else addNode(kind, quickAdd.flowPos);
    setRightPanelTab("inspector");
    setQuickAdd(null);
  };
  return (
    <div
      className="quick-add-menu"
      style={{
        left: Math.min(
          Math.max(16, quickAdd.screenX - (sidebarCollapsed ? 24 : 268)),
          window.innerWidth - 580
        ),
        top: Math.min(quickAdd.screenY - 52, window.innerHeight - 360),
      }}
    >
      <input
        type="text"
        autoFocus
        placeholder={quickAdd.fromNodeId
          ? (tr(locale, "Add the next step…"))
          : (tr(locale, "Add a node here…"))}
        value={quickAdd.query}
        onChange={(e) =>
          setQuickAdd({ ...quickAdd, query: e.target.value })
        }
        onKeyDown={(e) => {
          if (e.key === "Escape") setQuickAdd(null);
          if (e.key === "Enter" && quickAddKinds.length > 0) addQuickly(quickAddKinds[0]);
        }}
      />
      <div className="quick-add-list">
        {quickAddKinds.map((kind) => (
          <button
            key={kind}
            type="button"
            className="quick-add-item"
            title={getNodeDescription(kind, locale)}
            onClick={() => addQuickly(kind)}
          >
            <span
              className="loors-node-dot"
              style={{ background: NODE_BLUEPRINTS[kind].accent }}
            />
            <span>{getNodeLabel(kind, locale)}</span>
          </button>
        ))}
      </div>
    </div>
  );
}
