// Keep the path in sync with public/favicon.svg.
const LOOP = "M34 88V36Q34 28 42 28H45Q53 28 53 36V88Q53 96 45 96H44L83 70Q93 64 93 76V88Q93 96 85 96H42Q34 96 34 88Z";

export function LoorsMark({ size = 20, running = false, className = "" }: { size?: number; running?: boolean; className?: string }) {
  return (
    <svg
      className={`loors-mark ${running ? "is-running" : ""} ${className}`.trim()}
      width={size}
      height={size}
      viewBox="16 16 96 96"
      aria-hidden="true"
    >
      <rect x="16" y="16" width="96" height="96" rx="20" fill="#03051a" />
      <g fill="none" strokeWidth="10" strokeLinecap="round" strokeLinejoin="round">
        <path d={LOOP} stroke="#00efc5" />
        {running && (
          <g className="loors-mark-pulse">
            <path d={LOOP} pathLength="100" stroke="#78ffea" strokeDasharray="22 78" />
            <path d={LOOP} pathLength="100" stroke="white" strokeDasharray="9 91" />
          </g>
        )}
      </g>
    </svg>
  );
}
