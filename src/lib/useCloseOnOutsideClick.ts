import { useEffect, type RefObject } from "react";

/** Closes a menu when the person presses outside `ref` or, with `onEscape`, the Escape key. */
export function useCloseOnOutsideClick(
  open: boolean,
  ref: RefObject<HTMLElement | null>,
  setOpen: (open: false) => void,
  onEscape?: "close",
) {
  useEffect(() => {
    if (!open) return;
    const onDown = (event: MouseEvent) => {
      if (!ref.current?.contains(event.target as Node)) setOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    if (onEscape) document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open, ref, setOpen, onEscape]);
}
