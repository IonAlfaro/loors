/** Sends the clicks, the wheel and the keys of the person to the browser. */

import type { Dispatch, RefObject, SetStateAction } from "react";

export function useBrowserInput({
  agentBusy,
  active,
  viewportSize,
  setViewportFocused,
  viewportRef,
  postClickSyncRef,
  viewportSizeRef,
  inFlightRef,
  wheelTimerRef,
  pendingWheelRef,
  pendingTextRef,
  textTimerRef,
  canvasRef,
  callBrowser,
}: {
  agentBusy: boolean;
  active: boolean;
  viewportSize: { width: number; height: number; };
  setViewportFocused: Dispatch<SetStateAction<boolean>>;
  viewportRef: RefObject<HTMLDivElement | null>;
  postClickSyncRef: RefObject<number | null>;
  viewportSizeRef: RefObject<{ width: number; height: number; }>;
  inFlightRef: RefObject<boolean>;
  wheelTimerRef: RefObject<number | null>;
  pendingWheelRef: RefObject<{ x: number; y: number; dx: number; dy: number; } | null>;
  pendingTextRef: RefObject<string>;
  textTimerRef: RefObject<number | null>;
  canvasRef: RefObject<HTMLCanvasElement | null>;
  callBrowser: (payload: Record<string, unknown>, opts?: { showSpinner?: boolean; silent?: boolean; }) => Promise<void>;
}) {
  const mapPointerCoords = (clientX: number, clientY: number) => {
    const canvas = canvasRef.current;
    const vw = viewportSizeRef.current.width || viewportSize.width;
    const vh = viewportSizeRef.current.height || viewportSize.height;
    if (!canvas) return { x: 0, y: 0 };
    const rect = canvas.getBoundingClientRect();
    const natW = canvas.width || vw || Math.max(1, rect.width);
    const natH = canvas.height || vh || Math.max(1, rect.height);
    // Matches `object-fit: contain; object-position: top left;`
    const scale = Math.min(rect.width / natW, rect.height / natH);
    const renderedW = Math.max(1, natW * scale);
    const renderedH = Math.max(1, natH * scale);
    const relX = Math.max(0, Math.min(renderedW, clientX - rect.left));
    const relY = Math.max(0, Math.min(renderedH, clientY - rect.top));
    // Map rendered canvas ratio -> CSS logical viewport coordinates expected by CDP Input.dispatchMouseEvent
    return {
      x: Math.round((relX / renderedW) * vw),
      y: Math.round((relY / renderedH) * vh),
    };
  };

  const handleViewportMouseDown = (e: React.MouseEvent<HTMLCanvasElement>) => {
    if (agentBusy) return;
    e.preventDefault();
    viewportRef.current?.focus();
    setViewportFocused(true);
    const { x, y } = mapPointerCoords(e.clientX, e.clientY);
    const button = e.button === 2 ? "right" : e.button === 1 ? "middle" : "left";
    void callBrowser({
      action: "click",
      x,
      y,
      button,
      clickCount: e.detail >= 2 ? 2 : 1,
    });
    // Sync omnibox URL & tab title shortly after clicking in case the click triggered a navigation
    if (postClickSyncRef.current) window.clearTimeout(postClickSyncRef.current);
    postClickSyncRef.current = window.setTimeout(() => {
      postClickSyncRef.current = null;
      if (!inFlightRef.current && !agentBusy) {
        void callBrowser({ action: "status" }, { silent: true });
      }
    }, 900);
  };

  const handleViewportWheel = (e: React.WheelEvent<HTMLDivElement>) => {
    if (!active || agentBusy) return;
    const { x, y } = mapPointerCoords(e.clientX, e.clientY);
    if (pendingWheelRef.current) {
      pendingWheelRef.current.dx += e.deltaX;
      pendingWheelRef.current.dy += e.deltaY;
    } else {
      pendingWheelRef.current = { x, y, dx: e.deltaX, dy: e.deltaY };
    }
    if (!wheelTimerRef.current) {
      wheelTimerRef.current = window.setTimeout(() => {
        wheelTimerRef.current = null;
        if (inFlightRef.current) return; // Will flush immediately in finally()
        const p = pendingWheelRef.current;
        pendingWheelRef.current = null;
        if (p) {
          void callBrowser({ action: "wheel", x: p.x, y: p.y, deltaX: p.dx, deltaY: p.dy }, { silent: true });
        }
      }, 16);
    }
  };

  const handleViewportKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (!active || agentBusy) return;
    // Allow paste to be handled by onPaste
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "v") {
      return;
    }
    e.preventDefault();
    e.stopPropagation();

    const modifiers =
      (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);

    if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
      pendingTextRef.current += e.key;
      if (!textTimerRef.current) {
        textTimerRef.current = window.setTimeout(() => {
          textTimerRef.current = null;
          if (inFlightRef.current) return; // Will flush immediately in finally()
          const txt = pendingTextRef.current;
          pendingTextRef.current = "";
          if (txt) {
            void callBrowser({ action: "text", text: txt }, { silent: true });
          }
        }, 24);
      }
      return;
    }

    void callBrowser(
      {
        action: "key",
        key: e.key,
        code: e.code,
        modifiers,
      },
      { silent: true }
    );
  };

  const handleViewportPaste = (e: React.ClipboardEvent<HTMLDivElement>) => {
    if (!active || agentBusy) return;
    const text = e.clipboardData.getData("text");
    if (text) {
      e.preventDefault();
      void callBrowser({ action: "text", text }, { silent: true });
    }
  };

  return { handleViewportMouseDown, handleViewportWheel, handleViewportKeyDown, handleViewportPaste };
}
