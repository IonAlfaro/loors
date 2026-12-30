import { useEffect, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { nextRevealLength } from "./streamMarkdown";

export function prefersReducedMotion(): boolean {
  return typeof window !== "undefined" && Boolean(window.matchMedia?.("(prefers-reduced-motion: reduce)").matches);
}

/**
 * Text that arrives in bursts, handed out at an even pace. Text present when the component
 * mounts already finished is shown whole; once the stream ends, what is left still flows out.
 */
export function useSmoothText(text: string, streaming: boolean): string {
  // Coming back to a reply under way: what was already there is not written out again.
  const [shown, setShown] = useState(() => (streaming && text.length < 200 ? 0 : text.length));
  const latest = useRef(text);
  const position = useRef(shown);
  latest.current = text;
  const behind = shown < text.length;
  useEffect(() => {
    if (!behind) return;
    if (prefersReducedMotion() || document.hidden) {
      const timer = setInterval(() => {
        position.current = latest.current.length;
        setShown(position.current);
      }, 120);
      return () => clearInterval(timer);
    }
    // The first frame counts as one: its clock is the only one used, never another to compare with.
    let previous: number | null = null;
    let cost = 0;
    let frame = requestAnimationFrame(function step(now) {
      const elapsed = previous === null ? 16 : now - previous;
      // Long blocks take longer to draw: give them fewer, larger steps instead of dropped frames.
      if (elapsed >= Math.min(120, cost)) {
        previous = now;
        cost = latest.current.length > 40_000 ? 100 : latest.current.length > 12_000 ? 40 : 0;
        position.current = nextRevealLength(position.current, latest.current, elapsed);
        setShown(position.current);
      }
      // Caught up or not, it goes on until a render sees nothing left and stops it.
      frame = requestAnimationFrame(step);
    });
    return () => cancelAnimationFrame(frame);
  }, [behind]);
  // The text was replaced by a shorter one (a retry, another message): start from it.
  if (shown > text.length) {
    position.current = text.length;
    return text;
  }
  return behind ? text.slice(0, shown) : text;
}

/** Taller things take longer to open and close, so they all move at a similar speed. */
function revealMs(height: number): number {
  return Math.round(Math.min(460, Math.max(220, 180 + height * 0.8)));
}

/**
 * Opens and closes its content by height. While it closes it keeps showing what it had, so the
 * caller can drop the data at once. `appear` animates the first opening too.
 */
export function Reveal({ open, appear = false, className = "", children }: {
  open: boolean;
  appear?: boolean;
  className?: string;
  children: ReactNode;
}) {
  const [mounted, setMounted] = useState(open);
  const [expanded, setExpanded] = useState(open && !appear);
  const [settled, setSettled] = useState(open && !appear);
  const kept = useRef<ReactNode>(null);
  const box = useRef<HTMLDivElement>(null);
  if (open) kept.current = children;
  useLayoutEffect(() => {
    if (open) setMounted(true);
    else setSettled(false);
  }, [open]);
  useEffect(() => {
    if (!mounted) return;
    const ms = revealMs(box.current?.firstElementChild?.scrollHeight ?? 0);
    box.current?.style.setProperty("--reveal-ms", `${ms}ms`);
    // One frame at the starting height, or there is nothing to animate from.
    const frame = requestAnimationFrame(() => setExpanded(open));
    const timer = setTimeout(() => {
      if (open) setSettled(true);
      else { setMounted(false); kept.current = null; }
    }, ms + 40);
    return () => { cancelAnimationFrame(frame); clearTimeout(timer); };
  }, [open, mounted]);
  if (!mounted && !open) return null;
  return (
    <div ref={box} className={`reveal${expanded ? " is-open" : ""}${settled && open ? " is-settled" : ""} ${className}`} inert={!open || undefined}>
      <div className="reveal-clip">{open ? children : kept.current}</div>
    </div>
  );
}

/** Holds each value for at least `ms`, so quick changes do not flicker. */
export function useSteady<T>(value: T, key: string, ms: number): T {
  const [shown, setShown] = useState({ value, key });
  const since = useRef(0);
  const latest = useRef(value);
  latest.current = value;
  useEffect(() => {
    if (key === shown.key) return;
    const wait = Math.max(0, since.current + ms - performance.now());
    const timer = setTimeout(() => {
      since.current = performance.now();
      setShown({ value: latest.current, key });
    }, wait);
    return () => clearTimeout(timer);
  }, [key, shown.key, ms]);
  return key === shown.key ? value : shown.value;
}

/**
 * Keeps a growing feed at its end by gliding, not jumping. Moving up lets go of it; coming back
 * to the end takes hold again. Opening something to read it lets go too. `resetKey` changes
 * (another chat) go straight to the end. Only what the agent adds is followed (`active`): what
 * the person opens in a chat at rest stays where they opened it.
 */
export function useFollowScroll({ feedRef, stickRef, resetKey, active, onStickChange }: {
  feedRef: RefObject<HTMLDivElement | null>;
  stickRef: { current: boolean };
  resetKey: string;
  active: boolean;
  onStickChange: (stuck: boolean) => void;
}) {
  const wake = useRef<() => void>(() => {});
  const notify = useRef(onStickChange);
  notify.current = onStickChange;
  const activeRef = useRef(active);
  const activeUntil = useRef(0);
  // The last of the text and the closing of the tools still come after the turn has ended.
  if (activeRef.current && !active) activeUntil.current = performance.now() + 1500;
  activeRef.current = active;
  useLayoutEffect(() => {
    const feed = feedRef.current;
    if (!feed) return;
    const content = feed.firstElementChild;
    let frame = 0;
    let last = 0;
    let position = 0;
    let height = feed.scrollHeight;
    let previousTop = feed.scrollTop;
    // A chat that has just been opened is laid out in several passes: no gliding through them.
    const openedAt = performance.now();
    const end = () => feed.scrollHeight - feed.clientHeight;
    const step = (now: number) => {
      frame = 0;
      if (!stickRef.current) return;
      const target = end();
      const gap = target - feed.scrollTop;
      if (gap <= 0.5) return;
      if (now - openedAt < 400 || gap > feed.clientHeight * 1.5) {
        feed.scrollTop = target;
        return;
      }
      if (Math.abs(position - feed.scrollTop) > 1.5) position = feed.scrollTop;
      const elapsed = Math.min(50, last ? now - last : 16);
      last = now;
      position = Math.min(target, position + Math.max(0.5, gap * (1 - Math.exp(-elapsed / 80))));
      feed.scrollTop = position;
      frame = requestAnimationFrame(step);
    };
    const start = () => {
      if (frame) return;
      if (prefersReducedMotion()) { feed.scrollTop = end(); return; }
      last = 0;
      position = feed.scrollTop;
      frame = requestAnimationFrame(step);
    };
    const setStuck = (stuck: boolean) => {
      if (stickRef.current === stuck) return;
      stickRef.current = stuck;
      notify.current(stuck);
      if (stuck) start();
    };
    const onScroll = () => {
      const top = feed.scrollTop;
      const shrank = feed.scrollHeight < height;
      height = feed.scrollHeight;
      const gap = end() - top;
      // Only on the way down: a short move up from the end must not be taken back.
      if (gap <= 1 || (gap < 24 && top > previousTop)) setStuck(true);
      else if (top < previousTop - 1 && !shrank) setStuck(false);
      previousTop = top;
    };
    // The wheel says what the person wants before the glide can answer back.
    const onWheel = (event: WheelEvent) => {
      if (event.deltaY >= 0 || end() <= 0 || feed.scrollTop <= 0) return;
      // A box with its own scroll takes the wheel first.
      for (let el = event.target as Element | null; el && el !== feed; el = el.parentElement) {
        if (el.scrollTop > 0 && /auto|scroll/.test(getComputedStyle(el).overflowY)) return;
      }
      setStuck(false);
    };
    const onClick = (event: MouseEvent) => {
      const opener = (event.target as Element).closest?.('[aria-expanded="false"]');
      if (opener && activeRef.current && end() > 0) setStuck(false);
    };
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver((entries) => {
      height = feed.scrollHeight;
      if (!stickRef.current) return;
      const now = performance.now();
      const added = activeRef.current || now < activeUntil.current || now - openedAt < 1000;
      if (added || entries.some((entry) => entry.target === feed)) start();
      else if (end() - feed.scrollTop > 1) setStuck(false);
    });
    if (content) observer?.observe(content);
    observer?.observe(feed);
    feed.addEventListener("scroll", onScroll, { passive: true });
    feed.addEventListener("wheel", onWheel, { passive: true });
    // Before React changes aria-expanded.
    feed.addEventListener("click", onClick, true);
    wake.current = start;
    if (stickRef.current) feed.scrollTop = end();
    return () => {
      cancelAnimationFrame(frame);
      observer?.disconnect();
      feed.removeEventListener("scroll", onScroll);
      feed.removeEventListener("wheel", onWheel);
      feed.removeEventListener("click", onClick, true);
    };
  }, [feedRef, stickRef, resetKey]);
  return () => { stickRef.current = true; notify.current(true); wake.current(); };
}
