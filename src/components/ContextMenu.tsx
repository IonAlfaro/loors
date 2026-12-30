import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

export interface ContextMenuItem {
  id: string;
  label: string;
  icon?: ReactNode;
  danger?: boolean;
  disabled?: boolean;
  /** A thin line above this item, to group related actions. */
  separatorBefore?: boolean;
  onSelect: () => void;
}

interface OpenAt {
  x: number;
  y: number;
  items: ContextMenuItem[];
}

const MARGIN = 8;

function ContextMenu({ at, onClose }: { at: OpenAt; onClose: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: at.x, top: at.y });

  // Keep the menu inside the window: flip it over the cursor when it would run off an edge.
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const { width, height } = el.getBoundingClientRect();
    const left = at.x + width > window.innerWidth - MARGIN ? Math.max(MARGIN, at.x - width) : at.x;
    const top = at.y + height > window.innerHeight - MARGIN ? Math.max(MARGIN, at.y - height) : at.y;
    setPos({ left, top });
  }, [at]);

  useEffect(() => {
    ref.current?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus();
    const away = (event: Event) => {
      if (!ref.current?.contains(event.target as Node)) onClose();
    };
    const key = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        onClose();
        return;
      }
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
      event.preventDefault();
      const buttons = Array.from(ref.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? []);
      if (buttons.length === 0) return;
      const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
      const next = event.key === "ArrowDown" ? index + 1 : index - 1;
      buttons[(next + buttons.length) % buttons.length].focus();
    };
    document.addEventListener("mousedown", away, true);
    document.addEventListener("contextmenu", away, true);
    document.addEventListener("keydown", key, true);
    window.addEventListener("blur", onClose);
    window.addEventListener("resize", onClose);
    window.addEventListener("wheel", onClose, { passive: true });
    return () => {
      document.removeEventListener("mousedown", away, true);
      document.removeEventListener("contextmenu", away, true);
      document.removeEventListener("keydown", key, true);
      window.removeEventListener("blur", onClose);
      window.removeEventListener("resize", onClose);
      window.removeEventListener("wheel", onClose);
    };
  }, [onClose]);

  return createPortal(
    <div ref={ref} className="ctx-menu" role="menu" style={{ left: pos.left, top: pos.top }}>
      {at.items.map((item) => (
        <div key={item.id} className="ctx-menu-row">
          {item.separatorBefore && <div className="ctx-menu-sep" role="separator" />}
          <button
            type="button"
            role="menuitem"
            className={`ctx-menu-item${item.danger ? " danger" : ""}`}
            disabled={item.disabled}
            onClick={() => {
              onClose();
              item.onSelect();
            }}
          >
            {item.icon && <span className="ctx-menu-icon" aria-hidden="true">{item.icon}</span>}
            <span>{item.label}</span>
          </button>
        </div>
      ))}
    </div>,
    document.body,
  );
}

/** A right click on selected text keeps the native Copy menu instead of ours. */
export const hasTextSelection = () => Boolean(window.getSelection()?.toString());

/**
 * Right-click menus. `open(event, items)` shows the menu at the cursor; render `menu` once in
 * the component. Menus are a shortcut to actions that also exist as buttons, never the only way.
 */
export function useContextMenu() {
  const [at, setAt] = useState<OpenAt | null>(null);
  const close = useCallback(() => setAt(null), []);
  const open = useCallback(
    (event: { clientX: number; clientY: number; preventDefault: () => void; stopPropagation: () => void }, items: ContextMenuItem[]) => {
      event.preventDefault();
      event.stopPropagation();
      if (items.length > 0) setAt({ x: event.clientX, y: event.clientY, items });
    },
    [],
  );
  return { open, menu: at ? <ContextMenu at={at} onClose={close} /> : null };
}

export type ContextMenuControl = ReturnType<typeof useContextMenu>;
