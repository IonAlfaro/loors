import { useCallback, useLayoutEffect, useRef, useState } from "react";

/** Widths of the sidebar and right-hand panels, restored from the last session within sane bounds. */
/** Narrowest the project panel gets: its four tabs still show their icons and names. */
export const MIN_PANEL_WIDTH = 380;

export function usePanelWidths() {
  const saved = (key: string, min: number, max: number, fallback: number) => {
    const value = Number(localStorage.getItem(key));
    return Number.isFinite(value) && value >= min && value <= max ? value : fallback;
  };
  const [sidebarWidth, setSidebarWidth] = useState<number>(() => saved("loors_agent_left_w", MIN_SIDEBAR_WIDTH, 420, 252));
  const [rightPanelWidth, setRightPanelWidth] = useState<number>(() => saved("loors_agent_right_w", MIN_PANEL_WIDTH, 680, MIN_PANEL_WIDTH));
  const [diffPanelWidth, setDiffPanelWidth] = useState<number>(() => saved("loors_agent_diff_w", MIN_PANEL_WIDTH, 680, 420));
  const [browserPanelWidth, setBrowserPanelWidth] = useState<number>(() => saved("loors_agent_browser_w", 420, 980, 580));
  return {
    sidebarWidth,
    setSidebarWidth,
    rightPanelWidth,
    setRightPanelWidth,
    diffPanelWidth,
    setDiffPanelWidth,
    browserPanelWidth,
    setBrowserPanelWidth,
  };
}

/** Narrowest the conversations sidebar ever gets, whatever its button needs. */
const MIN_SIDEBAR_WIDTH = 190;

/**
 * The narrowest sidebar that still shows the text of its "New conversation" button on one line.
 * Measured rather than fixed: it depends on the language, the font and the theme.
 */
export function useSidebarMinWidth(open: boolean) {
  const labelRef = useRef<HTMLSpanElement>(null);
  const [minWidth, setMinWidth] = useState(MIN_SIDEBAR_WIDTH);
  useLayoutEffect(() => {
    const label = labelRef.current;
    const sidebar = label?.closest("aside");
    if (!open || !label || !sidebar) return;
    const measure = () => {
      // From the left edge to the end of the text, plus what is to its right up to the sidebar's edge.
      let needed = label.getBoundingClientRect().right - sidebar.getBoundingClientRect().left;
      for (let el = label.parentElement; el; el = el.parentElement) {
        const style = getComputedStyle(el);
        needed += parseFloat(style.paddingRight) + parseFloat(style.borderRightWidth);
        if (el === sidebar) break;
      }
      setMinWidth(Math.max(MIN_SIDEBAR_WIDTH, Math.ceil(needed)));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(label);
    return () => observer.disconnect();
  }, [open]);
  return { labelRef, minWidth };
}

/** The models the user pinned or hid in the picker, remembered between sessions. */
export function useModelShortlist() {
  const [pinnedModels, setPinnedModels] = useState<string[]>(() => {
    try {
      const raw = localStorage.getItem("loors_pinned_models");
      return raw ? (JSON.parse(raw) as string[]) : [];
    } catch {
      return [];
    }
  });
  const [hiddenModels, setHiddenModels] = useState<string[]>(() => {
    try {
      const raw = localStorage.getItem("loors_hidden_models");
      return raw ? (JSON.parse(raw) as string[]) : [];
    } catch {
      return [];
    }
  });
  const [showHiddenModels, setShowHiddenModels] = useState(false);
  const [collapsedModelGroups, setCollapsedModelGroups] = useState<Record<string, boolean>>({});
  const togglePinModel = useCallback((modelKey: string) => {
    setPinnedModels((prev) => {
      const next = prev.includes(modelKey)
        ? prev.filter((k) => k !== modelKey)
        : [modelKey, ...prev];
      try {
        localStorage.setItem("loors_pinned_models", JSON.stringify(next));
      } catch {
        // ignore
      }
      return next;
    });
  }, []);

  const toggleHideModel = useCallback((modelKey: string) => {
    setHiddenModels((prev) => {
      const hiding = !prev.includes(modelKey);
      const next = hiding
        ? [...prev, modelKey]
        : prev.filter((k) => k !== modelKey);
      try {
        localStorage.setItem("loors_hidden_models", JSON.stringify(next));
      } catch {
        // ignore
      }
      if (hiding) {
        setPinnedModels((pins) => {
          if (!pins.includes(modelKey)) return pins;
          const nextPins = pins.filter((k) => k !== modelKey);
          try {
            localStorage.setItem("loors_pinned_models", JSON.stringify(nextPins));
          } catch {
            // ignore
          }
          return nextPins;
        });
      }
      return next;
    });
  }, []);
  return {
    pinnedModels,
    setPinnedModels,
    hiddenModels,
    setHiddenModels,
    showHiddenModels,
    setShowHiddenModels,
    collapsedModelGroups,
    setCollapsedModelGroups,
    togglePinModel,
    toggleHideModel,
  };
}
