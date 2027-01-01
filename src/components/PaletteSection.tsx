/** A collapsible category shared by Studio palettes. */
import { useState, type ReactNode } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";

export function PaletteSection({ title, count, children, forceOpen = false, collapsed: controlled, onToggle }: {
  title: string;
  count: number;
  children: ReactNode;
  forceOpen?: boolean;
  collapsed?: boolean;
  onToggle?: () => void;
}) {
  const [collapsed, setCollapsed] = useState(false);
  const closed = (controlled ?? collapsed) && !forceOpen;
  const Chevron = closed ? ChevronRight : ChevronDown;
  return <div className="palette-section">
    <button type="button" className="palette-section-toggle" aria-expanded={!closed}
      onClick={() => onToggle ? onToggle() : setCollapsed(!collapsed)}>
      <Chevron size={12} />
      <span className="panel-title" style={{ marginBottom: 0 }}>{title}</span>
      <span className="palette-count">{count}</span>
    </button>
    {!closed && <div className="palette-grid">{children}</div>}
  </div>;
}
