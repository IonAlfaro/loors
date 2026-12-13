/** The ring: an open loop from -60° round to 240°, so the gap sits at the top right. */
const R = 19;
const C = 32;
const polar = (deg: number) => {
  const a = (deg * Math.PI) / 180;
  return { x: +(C + R * Math.cos(a)).toFixed(2), y: +(C + R * Math.sin(a)).toFixed(2) };
};
const START = polar(-60);
const HEAD = polar(240);
const RING = `M ${START.x} ${START.y} A ${R} ${R} 0 1 1 ${HEAD.x} ${HEAD.y}`;

/**
 * Loors mark: the agent loop. An open ring, the task at its centre, and the ember node at the
 * ring's end is the agent running round it; while something runs, the loop turns.
 */
export function LoorsMark({ size = 20, running = false, className = "" }: { size?: number; running?: boolean; className?: string }) {
  return (
    <svg
      className={`loors-mark ${running ? "is-running" : ""} ${className}`.trim()}
      width={size}
      height={size}
      viewBox="4 4 56 56"
      aria-hidden="true"
    >
      <circle className="loors-mark-core" cx={C} cy={C} r="5" fill="var(--logo-core, currentColor)" />
      <g className="loors-mark-loop">
        <path d={RING} fill="none" stroke="currentColor" strokeWidth="7.5" strokeLinecap="round" />
        <circle className="loors-mark-head" cx={HEAD.x} cy={HEAD.y} r="6.5" fill="var(--logo-ember, #ff8a3d)" />
      </g>
    </svg>
  );
}
