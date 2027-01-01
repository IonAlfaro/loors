/** Points out which interface components require scrolling from the initial preview. */

import { useLayoutEffect, useRef, useState, type RefObject } from "react";
import type { Translate } from "../../translations/translate";

export function PreviewOverflowNotice({ viewportRef, L }: {
  viewportRef: RefObject<HTMLDivElement | null>;
  L: Translate;
}) {
  const [labels, setLabels] = useState("");
  const notice = useRef<HTMLParagraphElement>(null);
  useLayoutEffect(() => {
    const viewport = viewportRef.current;
    if (!viewport) return;
    const update = () => {
      const frame = viewport.getBoundingClientRect();
      const usableBottom = frame.top + viewport.clientHeight + (notice.current?.offsetHeight ?? 0);
      const usableRight = frame.left + viewport.clientWidth;
      const outside = Array.from(viewport.querySelectorAll<HTMLElement>("[data-widget-label]"))
        .filter((widget) => {
          const rect = widget.getBoundingClientRect();
          return rect.right + viewport.scrollLeft > usableRight + 1
            || rect.bottom + viewport.scrollTop > usableBottom + 1;
        })
        .map((widget) => widget.dataset.widgetLabel)
        .filter(Boolean);
      setLabels([...new Set(outside)].join(", "));
    };
    const observer = new ResizeObserver(update);
    observer.observe(viewport);
    const canvas = viewport.querySelector(".miniapp-layout");
    if (canvas) observer.observe(canvas);
    update();
    return () => observer.disconnect();
  }, [viewportRef]);
  return labels ? <p ref={notice} role="status" className="interface-overflow-notice">
    {L("Scroll to reach these components: {names}.", { names: labels })}
  </p> : null;
}
