/** A line of the console log, with its right-click menu. */

import { Copy, Crosshair, Trash2 } from "lucide-react";
import type { GraphStoreState } from "../../store/useGraphStore";
import { type Locale, tr, type Translate } from "../../translations/translate.ts";
import { type ContextMenuControl, hasTextSelection } from "../ContextMenu";

export function LogLine({
  onFocusNode,
  locale,
  L,
  nodeIds,
  clearLogs,
  contextMenu,
  filteredLogs,
  entry,
}: {
  onFocusNode: (id: string) => void;
  locale: Locale;
  L: Translate;
  nodeIds: Set<string>;
  clearLogs: () => void;
  contextMenu: ContextMenuControl;
  filteredLogs: GraphStoreState["logs"];
  entry: GraphStoreState["logs"][number];
}) {
  return (
    <div className={`log-line stream-${entry.stream}`}
      onContextMenu={(event) => {
        if (hasTextSelection()) return;
        const format = (e: typeof entry) => `${e.timestamp} #${e.iteration} ${e.nodeTitle} [${e.stream}] ${e.text}`;
        const copy = (text: string) => void navigator.clipboard?.writeText(text).catch(() => undefined);
        contextMenu.open(event, [
          { id: "line", icon: <Copy size={14} />, label: tr(locale, "Copy line"), onSelect: () => copy(format(entry)) },
          { id: "text", icon: <Copy size={14} />, label: tr(locale, "Copy text only"), onSelect: () => copy(entry.text) },
          ...(nodeIds.has(entry.nodeId)
            ? [{ id: "node", icon: <Crosshair size={14} />, label: tr(locale, "Center node"), onSelect: () => onFocusNode(entry.nodeId) }]
            : []),
          {
            id: "all", icon: <Copy size={14} />, separatorBefore: true,
            label: tr(locale, "Copy the {count} visible entries", { count: filteredLogs.length }),
            onSelect: () => copy(filteredLogs.map(format).join("\n")),
          },
          { id: "clear", icon: <Trash2 size={14} />, danger: true, label: tr(locale, "Clear logs"), onSelect: clearLogs },
        ]);
      }}>
      <span className="log-time">{entry.timestamp}</span>
      <span className="log-iter">#{entry.iteration}</span>
      {nodeIds.has(entry.nodeId) ? (
        <button type="button" className="log-node log-node-link"
          title={`${L("Center node")} · ${entry.nodeTitle}`}
          onClick={() => onFocusNode(entry.nodeId)}>
          {entry.nodeTitle}
        </button>
      ) : <span className="log-node">{entry.nodeTitle}</span>}
      <span className="log-text"><small className="log-channel">{entry.stream}</small>{entry.text}</span>
    </div>
  );
}
