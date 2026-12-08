import { PanelLeftClose, PanelLeftOpen, PanelRightClose, PanelRightOpen } from "lucide-react";
import { useGraphStore } from "../store/useGraphStore";

/**
 * Show/hide a side panel. It lives at the outer edge of the top bar of the content area (not in the
 * global rail), so it sits next to the panel it controls and stays reachable when the panel is closed.
 */
export function PanelToggle({ side, locale }: { side: "left" | "right"; locale: string }) {
  const open = useGraphStore((s) => (side === "left" ? s.leftPanelOpen : s.rightPanelOpen));
  const setOpen = useGraphStore((s) => (side === "left" ? s.setLeftPanelOpen : s.setRightPanelOpen));
  const es = locale === "es";
  const name = side === "left" ? (es ? "panel izquierdo" : "left panel") : es ? "panel derecho" : "right panel";
  const label = `${open ? (es ? "Ocultar" : "Hide") : es ? "Mostrar" : "Show"} ${name}`;
  const shortcut = side === "left" ? "Ctrl+B" : "Ctrl+Shift+B";
  const Icon = side === "left" ? (open ? PanelLeftClose : PanelLeftOpen) : open ? PanelRightClose : PanelRightOpen;
  return (
    <button
      type="button"
      className="icon-btn panel-toggle"
      aria-label={label}
      aria-pressed={open}
      title={`${label} (${shortcut})`}
      onClick={() => setOpen(!open)}
    >
      <Icon size={16} />
    </button>
  );
}
