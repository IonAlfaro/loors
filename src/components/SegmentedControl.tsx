/** A group of buttons for choosing one active option. */

import type { LucideIcon } from "lucide-react";

interface SegmentedOption<Value extends string> {
  value: Value;
  label: string;
  icon?: LucideIcon;
}

interface SegmentedControlProps<Value extends string> {
  label: string;
  value: Value;
  options: readonly SegmentedOption<Value>[];
  onChange: (value: Value) => void;
  className?: string;
}

export function SegmentedControl<Value extends string>({
  label, value, options, onChange, className,
}: SegmentedControlProps<Value>) {
  return (
    <div className={className ? `segmented-control ${className}` : "segmented-control"} role="group" aria-label={label}>
      {options.map(({ value: option, label, icon: Icon }) => (
        <button key={option} type="button" aria-pressed={option === value} onClick={() => onChange(option)}>
          {Icon && <Icon size={15} aria-hidden="true" />}
          {label}
        </button>
      ))}
    </div>
  );
}
