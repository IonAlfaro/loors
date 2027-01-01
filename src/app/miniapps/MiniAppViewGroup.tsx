/** Switches between components sharing one frame in a published miniapp. */

import { useState, type ReactNode } from "react";
import { SegmentedControl } from "../../components/SegmentedControl";
import { componentIcons } from "./interfaceCatalog";
import type { MiniAppWidget } from "./model";

interface Entry {
  widget: MiniAppWidget;
  cell: ReactNode;
}

export function MiniAppViewGroup({ label, entries }: { label: string; entries: Entry[] }) {
  const [selected, setSelected] = useState(entries[0].widget.id);
  const active = entries.some(({ widget }) => widget.id === selected) ? selected : entries[0].widget.id;
  return (
    <div className="miniapp-view-group">
      <SegmentedControl label={label} value={active} onChange={setSelected}
        options={entries.map(({ widget }) => ({
          value: widget.id,
          label: widget.viewLabel?.trim() || widget.label,
          icon: componentIcons[widget.kind],
        }))}
      />
      {entries.map(({ widget, cell }) => <div className="miniapp-view-content" key={widget.id} hidden={widget.id !== active}>{cell}</div>)}
    </div>
  );
}

