import { AlertCircle, AlertTriangle, Info, X } from "lucide-react";
import type { ReactNode } from "react";

export type NoticeLevel = "error" | "warning" | "info";

const ICONS = { error: AlertCircle, warning: AlertTriangle, info: Info } as const;

/** The icon already says "error", so a leading "Error:" in the message is redundant noise. */
export function cleanMessage(message: string): string {
  return message.replace(/^\s*Error:\s*/i, "").trim() || message;
}

/**
 * One inline notice for the whole app: three levels, optional dismiss and action.
 * Errors keep the existing `hw-error` look; warning and info are tinted differently.
 */
export function Notice({
  level = "error",
  children,
  onDismiss,
  dismissLabel = "Dismiss",
  action,
  className = "",
}: {
  level?: NoticeLevel;
  children: ReactNode;
  onDismiss?: () => void;
  dismissLabel?: string;
  action?: { label: string; onClick: () => void };
  className?: string;
}) {
  const Icon = ICONS[level];
  return (
    <div className={`hw-error notice is-${level} ${className}`.trim()} role={level === "info" ? "status" : "alert"}>
      <Icon size={14} aria-hidden="true" className="hw-error-icon" />
      <span className="hw-error-text">{typeof children === "string" ? cleanMessage(children) : children}</span>
      {action && (
        <button type="button" className="notice-action" onClick={action.onClick}>
          {action.label}
        </button>
      )}
      {onDismiss && (
        <button type="button" className="hw-error-close" aria-label={dismissLabel} onClick={onDismiss}>
          <X size={12} aria-hidden="true" />
        </button>
      )}
    </div>
  );
}
