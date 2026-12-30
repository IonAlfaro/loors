import { useRef, useState } from "react";
import { useCloseOnOutsideClick } from "./useCloseOnOutsideClick.ts";

/** Closes a popover on an outside click or Escape. */
export function usePopover() {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  useCloseOnOutsideClick(open, rootRef, setOpen, "close");
  return { open, setOpen, rootRef };
}
