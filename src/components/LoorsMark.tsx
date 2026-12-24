/** Three blades that chase each other round a triangle. Keep them in sync with public/favicon.svg and index.html. */
export const LOORS_BLADES = [
  "M31.7 3.3C33 2.7 37.9 4.2 48 8.2L87.9 24.3C105.7 32.2 108 35.4 105.4 45.7C103.6 51.6 99 62.8 94.7 72.3C91.1 80 88.7 80.3 84.5 73.7C76 61 65 46.6 56 35.3L35.7 10.1C30.9 4.2 30.7 3.7 31.7 3.3Z",
  "M46.7 33.5C41.6 34.4 34.8 37.2 27 41.6C8.1 52 4 58.3 3.6 67C3.5 70 4.3 76.6 5 82.4C7.5 99 9.5 113 11.8 124.3C12.1 125.6 12.8 125.1 13.7 122.8C17.5 113 22 102.5 30.9 82.1L47.5 43.5C51.8 34.2 51.5 32.7 46.7 33.5Z",
  "M122.3 75L47.2 88C36.1 89.9 32.7 90.8 30.6 92.4C25.3 96.3 26.4 101.3 34.6 110C48.6 125 56 127.1 67.5 119.3C77 113 92 101 105.9 90.6C112.5 86 120.9 79.1 123.5 76.2C124.7 75 124.4 74.7 122.3 75Z",
];

/** The symbol on its own, with no plate behind it: it sits on whatever the screen has. */
export function LoorsMark({ size = 20, running = false, className = "" }: { size?: number; running?: boolean; className?: string }) {
  return (
    <svg
      className={`loors-mark ${running ? "is-running" : ""} ${className}`.trim()}
      width={size}
      height={size}
      viewBox="0 0 128 128"
      fill="var(--logo-accent)"
      aria-hidden="true"
    >
      {LOORS_BLADES.map((blade) => <path key={blade} d={blade} />)}
    </svg>
  );
}
