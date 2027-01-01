/** A compact icon palette for an application, with names available to assistive technology. */

import { ChevronDown } from "lucide-react";
import { usePopover } from "../../lib/usePopover";
import type { Translate } from "../../translations/translate";
import { appIcons, readAppIcon, type AppIconName } from "./appIcons";

const labels = { panels: "Default icon", chat: "Chat", book: "Book", globe: "Globe", calendar: "Calendar",
  activity: "Metric", folder: "Folder", table: "Table", tools: "Tools", heart: "Heart" } as const;

export function AppIconPicker({ icon, disabled, onSelect, L }: {
  icon: AppIconName; disabled: boolean; onSelect: (icon: AppIconName) => void; L: Translate;
}) {
  const { open, setOpen, rootRef } = usePopover();
  const CurrentIcon = appIcons[icon];
  return <div className="interface-icon-picker" ref={rootRef}>
    <span>{L("Icon")}</span>
    <button type="button" className="interface-icon-trigger" aria-label={L("Icon")}
      aria-expanded={open} disabled={disabled} onClick={() => setOpen(!open)}>
      <CurrentIcon size={17} aria-hidden="true" /><ChevronDown size={13} aria-hidden="true" />
    </button>
    {open && <div className="interface-icon-grid" role="group" aria-label={L("Choose an icon")}>
      {Object.entries(appIcons).map(([key, Icon]) => {
        const id = readAppIcon(key);
        return <button type="button" className="icon-btn" key={id} aria-label={L(labels[id])}
          aria-pressed={icon === id} onClick={() => {
            onSelect(id);
            setOpen(false);
            rootRef.current?.querySelector("button")?.focus();
          }}><Icon size={19} aria-hidden="true" /></button>;
      })}
    </div>}
  </div>;
}
