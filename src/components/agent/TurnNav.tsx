import { useCallback, useEffect, useState, type RefObject } from "react";
import { prefersReducedMotion } from "../../lib/motion";
import type { AgentChatMessage } from "../../types/graph";

/** Marks beyond this many would not fit; the latest ones are kept. */
const MAX_MARKS = 30;

/**
 * Finding the way in a long chat: the question being answered stays at the top once it has
 * scrolled away, and there is a mark at the side for each message of the person.
 */
export function TurnNav({ feedRef, messages, locale, onLeaveEnd }: {
  feedRef: RefObject<HTMLDivElement | null>;
  messages: AgentChatMessage[];
  locale: string;
  /** The person goes somewhere else in the chat: stop following its end. */
  onLeaveEnd: () => void;
}) {
  const [view, setView] = useState({ marks: "", current: -1, gone: false });
  const rows = useCallback(() => [...(feedRef.current?.querySelectorAll<HTMLElement>(".agent-user-row") ?? [])], [feedRef]);
  useEffect(() => {
    const feed = feedRef.current;
    if (!feed) return;
    let frame = 0;
    const measure = () => {
      frame = 0;
      const top = feed.getBoundingClientRect().top;
      let current = -1;
      let gone = false;
      const marks: string[] = [];
      for (const row of rows()) {
        const index = row.dataset.index!;
        marks.push(index);
        const box = row.getBoundingClientRect();
        if (box.top - top < 48) { current = Number(index); gone = box.bottom < top + 4; }
      }
      const next = { marks: marks.slice(-MAX_MARKS).join(), current, gone };
      setView((now) => (now.marks === next.marks && now.current === next.current && now.gone === next.gone ? now : next));
    };
    const plan = () => { frame ||= requestAnimationFrame(measure); };
    plan();
    feed.addEventListener("scroll", plan, { passive: true });
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(plan);
    observer?.observe(feed);
    return () => { cancelAnimationFrame(frame); feed.removeEventListener("scroll", plan); observer?.disconnect(); };
  }, [feedRef, rows, messages.length]);

  const go = (index: number) => {
    const feed = feedRef.current;
    const row = rows().find((el) => el.dataset.index === String(index));
    if (!feed || !row) return;
    onLeaveEnd();
    const land = (behavior: ScrollBehavior) => row.scrollIntoView({ block: "start", behavior });
    if (prefersReducedMotion()) { land("auto"); return; }
    // Older messages get their real height only when they come into view, so the end of the way
    // can move while going there: land on it once arrived, unless the person took over.
    let left = 40;
    let steady = 0;
    let frame = 0;
    const stop = () => {
      cancelAnimationFrame(frame);
      feed.removeEventListener("scrollend", arrive);
      for (const type of ["wheel", "pointerdown", "keydown"]) feed.removeEventListener(type, stop);
    };
    const settle = () => {
      const before = row.getBoundingClientRect().top;
      land("auto");
      steady = Math.abs(row.getBoundingClientRect().top - before) < 1 ? steady + 1 : 0;
      if (steady < 6 && --left > 0) frame = requestAnimationFrame(settle);
      else stop();
    };
    const arrive = () => { feed.removeEventListener("scrollend", arrive); settle(); };
    feed.addEventListener("scrollend", arrive);
    for (const type of ["wheel", "pointerdown", "keydown"]) feed.addEventListener(type, stop, { passive: true });
    land("smooth");
  };
  const es = locale === "es";
  const textOf = (index: number) => messages[index]?.content.trim().replace(/\s+/g, " ").slice(0, 160) || (es ? "Archivo adjunto" : "Attachment");
  const marks = view.marks ? view.marks.split(",").map(Number).filter((index) => messages[index]) : [];
  const pinned = view.gone && Boolean(messages[view.current]);
  return (
    <div className="agent-turn-nav">
      <button type="button" className={`agent-pinned-question${pinned ? " is-shown" : ""}`} inert={!pinned || undefined}
        title={es ? "Volver a tu mensaje" : "Back to your message"} onClick={() => go(view.current)}>
        <span className="truncate-text">{messages[view.current] ? textOf(view.current) : ""}</span>
      </button>
      {marks.length > 2 && (
        <nav className="agent-turn-marks" aria-label={es ? "Tus mensajes" : "Your messages"}>
          {marks.map((index) => (
            <button key={index} type="button" title={textOf(index)} aria-label={textOf(index)} aria-current={index === view.current ? "true" : undefined} onClick={() => go(index)} />
          ))}
        </nav>
      )}
    </div>
  );
}
