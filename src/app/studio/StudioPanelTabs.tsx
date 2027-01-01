/** Shared Studio panel chrome for editor-specific tools. */
import type { ReactNode } from "react";

export interface StudioPanelTab {
  id: string;
  label: string;
  icon: ReactNode;
  content: ReactNode;
}

export function StudioPanelTabs({ tabs, active, onChange, hidden, label }: {
  tabs: StudioPanelTab[];
  active: string;
  onChange: (id: string) => void;
  hidden?: boolean;
  label?: string;
}) {
  return <aside className="loors-right-panel" aria-label={label} style={{ display: hidden ? "none" : "flex" }}>
    <div className="right-panel-heading">
      <div className="right-panel-tabs" role="tablist">
        {tabs.map(({ id, label, icon }) => <button key={id} type="button" role="tab"
          aria-selected={active === id} className={`right-panel-tab ${active === id ? "active" : ""}`}
          onClick={() => onChange(id)}>
          {icon}<span>{label}</span>
        </button>)}
      </div>
    </div>
    {tabs.map(({ id, content }) => <div key={id} className="right-panel-pane" hidden={active !== id}
      style={{ display: active === id ? "flex" : "none" }}>{content}</div>)}
  </aside>;
}
