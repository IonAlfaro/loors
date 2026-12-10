const N = 16;

/** Points of a lemniscate (the ∞ of the loop), one node per step. */
const DOTS = Array.from({ length: N }, (_, i) => {
  const t = (i / N) * 2 * Math.PI;
  const d = 1 + Math.sin(t) ** 2;
  const last = i === N - 1;
  return {
    x: +(32 + (26 * Math.cos(t)) / d).toFixed(1),
    y: +(32 + (26 * Math.sin(t) * Math.cos(t)) / d).toFixed(1),
    r: last ? 5.2 : +(2.6 + (2 * i) / N).toFixed(1),
    o: last ? 1 : +(0.3 + (0.7 * i) / N).toFixed(2),
    last,
  };
});

/** Loors mark: an infinity of nodes. The ember node is the agent running the loop. */
export function LoorsMark({ size = 20, running = false, className = "" }: { size?: number; running?: boolean; className?: string }) {
  return (
    <svg
      className={`loors-mark ${running ? "is-running" : ""} ${className}`.trim()}
      width={size * 1.5}
      height={size * 0.8}
      viewBox="3 19 58 26"
      aria-hidden="true"
    >
      {DOTS.map((p, i) => (
        <circle
          key={i}
          className={p.last ? "loors-mark-head" : "loors-mark-dot"}
          cx={p.x}
          cy={p.y}
          r={p.r}
          fill={p.last ? "var(--ember)" : "currentColor"}
          opacity={p.o}
          style={{ ["--i" as string]: i }}
        />
      ))}
    </svg>
  );
}
