/** Search and scrolling container shared by Studio palettes. */
import type { ComponentPropsWithoutRef } from "react";
import { Search } from "lucide-react";

export function StudioPalette({ children, filter, onFilter, placeholder, className = "", ...props }:
  ComponentPropsWithoutRef<"aside"> & { filter: string; onFilter: (value: string) => void; placeholder: string }) {
  return <aside {...props} className={`loors-sidebar ${className}`}>
    <div className="sidebar-search">
      <Search size={14} className="sidebar-search-icon" aria-hidden="true" />
      <input type="text" aria-label={placeholder} placeholder={placeholder} value={filter}
        onChange={(event) => onFilter(event.target.value)} />
    </div>
    {children}
  </aside>;
}
