/**
 * Menus that open from a small button (reasoning effort, model, permissions…) are positioned
 * relative to it and can run past the window edge. Instead of teaching every menu to measure
 * itself, watch for them being added and nudge any that overflow back inside the window.
 */
const POPOVER_SELECTOR = ".effort-popover, .model-popover, .composer-pin-popover, .cs-popover";
const MARGIN = 8;

/** Fixed menus are placed by the component that opened them (inline top/left): only clamp them. */
function clampFixed(el: HTMLElement) {
  const rect = el.getBoundingClientRect();
  if (rect.width === 0) return;
  const left = Math.max(MARGIN, Math.min(rect.left, window.innerWidth - MARGIN - rect.width));
  const top = Math.max(MARGIN, Math.min(rect.top, window.innerHeight - MARGIN - rect.height));
  if (Math.abs(left - rect.left) > 0.5) el.style.left = `${left}px`;
  if (Math.abs(top - rect.top) > 0.5) el.style.top = `${top}px`;
}

/**
 * The menus of the message box open upwards, and the chat column cuts what goes past its top. With the
 * box halfway up, as in an empty conversation, they get the room there is and scroll.
 */
function limitHeight(el: HTMLElement) {
  const column = el.closest(".composer-wrap")?.closest(".agent-chat-column");
  if (!column) return;
  el.style.maxHeight = "";
  const room = Math.floor(el.getBoundingClientRect().bottom - Math.max(0, column.getBoundingClientRect().top) - MARGIN);
  const limit = parseFloat(getComputedStyle(el).maxHeight);
  if (room > 0 && !(limit <= room)) el.style.maxHeight = `${room}px`;
}

function fitInside(el: HTMLElement) {
  if (getComputedStyle(el).position === "fixed") {
    clampFixed(el);
    return;
  }
  limitHeight(el);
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
