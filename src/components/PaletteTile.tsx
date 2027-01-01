/** A Studio palette entry with shared icon and label styling. */
import type { ButtonHTMLAttributes, ReactNode } from "react";

export function PaletteTile({ icon, label, ...buttonProps }: Omit<ButtonHTMLAttributes<HTMLButtonElement>, "children"> & {
  icon: ReactNode;
  label: string;
}) {
  return <button {...buttonProps} type="button" className="palette-tile">
    <span className="palette-tile-icon" aria-hidden="true">{icon}</span>
    <span className="palette-tile-name">{label}</span>
  </button>;
}
