/**
 * Menus that open from a small button (reasoning effort, model, permissions…) are positioned
 * relative to it and can run past the window edge. Instead of teaching every menu to measure
 * itself, watch for them being added and nudge any that overflow back inside the window.
 */
const POPOVER_SELECTOR = ".effort-popover, .model-popover";
const MARGIN = 8;

function fitInside(el: HTMLElement) {
  el.style.left = "";
  el.style.right = "";
  let rect = el.getBoundingClientRect();
  if (rect.width === 0 || rect.right <= window.innerWidth - MARGIN) return;
  // Align the menu's right edge with its button instead of its left edge.
  el.style.left = "auto";
  el.style.right = "0";
  rect = el.getBoundingClientRect();
  if (rect.left < MARGIN) el.style.right = `${rect.left - MARGIN}px`;
}

export function installPopoverFit(): () => void {
  if (typeof document === "undefined" || typeof MutationObserver === "undefined") return () => {};
  const observer = new MutationObserver((records) => {
    for (const record of records) {
      record.addedNodes.forEach((node) => {
        if (!(node instanceof HTMLElement)) return;
        if (node.matches(POPOVER_SELECTOR)) fitInside(node);
        node.querySelectorAll<HTMLElement>(POPOVER_SELECTOR).forEach(fitInside);
      });
    }
  });
  observer.observe(document.body, { childList: true, subtree: true });
  return () => observer.disconnect();
}
