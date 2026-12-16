/** The full "Loors" logo of docs/logo.svg without its dark plate, so it sits on any background. */
export function LoorsWordmark({ className = "" }: { className?: string }) {
  return (
    <svg className={className} viewBox="0 0 330 112" role="img" aria-label="Loors">
      <g transform="translate(6 0)">
        <path
          transform="translate(-10 -6)"
          d="M34 88V36Q34 28 42 28H45Q53 28 53 36V88Q53 96 45 96H44L83 70Q93 64 93 76V88Q93 96 85 96H42Q34 96 34 88Z"
          fill="none"
          stroke="var(--logo-accent, #00efc5)"
          strokeWidth="10"
          strokeLinejoin="round"
        />
        <path fill="currentColor" d="M104 37h12v39h22v12h-34z M234 48h11v6q5-9 16-6l-2 11q-13-3-13 12v17h-12z M296 52l-6 8c-5-4-14-5-14-1 0 5 22 2 22 17 0 14-21 18-35 7l6-8c8 6 17 6 17 2 0-5-22-3-22-17 0-13 18-17 32-8z" />
        <path fill="none" stroke="currentColor" strokeWidth="9.5" d="M184 68C175 59 171 52 161 52a16 16 0 0 0 0 32c10 0 14-7 23-16s13-16 23-16a16 16 0 0 1 0 32c-10 0-14-7-23-16Z" />
      </g>
    </svg>
  );
}
