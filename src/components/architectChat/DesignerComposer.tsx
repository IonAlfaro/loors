/** Shared prompt input, model controls and actions for the Studio designers. */
import type { ComponentPropsWithRef, ReactNode } from "react";
import { ArrowUp } from "lucide-react";

export function DesignerComposer({ input, controls, actions }: {
  input: ComponentPropsWithRef<"textarea">;
  controls: ReactNode;
  actions: ReactNode;
}) {
  return <div className="architect-composer-box">
    <textarea rows={2} {...input} />
    <div className="architect-composer-bar">
      <div className="architect-attach-actions">{controls}</div>
      <div className="composer-action-group">{actions}</div>
    </div>
  </div>;
}

export function DesignerSendButton({ label, disabled, onClick }: {
  label: string; disabled: boolean; onClick: () => void;
}) {
  return <button type="button" className="composer-send-btn" title={label} aria-label={label}
    disabled={disabled} onClick={onClick}><ArrowUp size={16} strokeWidth={2.3} /></button>;
}
