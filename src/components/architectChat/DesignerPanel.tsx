/** Shared conversation and input layout for the Studio designers. */
import type { ComponentPropsWithRef, ComponentPropsWithoutRef, ReactNode } from "react";
import { ArrowUpRight, CircleAlert, Sparkles } from "lucide-react";

export function DesignerPanel({ className = "", ...props }: ComponentPropsWithoutRef<"div">) {
  return <div {...props} className={`architect-drawer ${className}`} />;
}

export function DesignerMessages(props: ComponentPropsWithRef<"div">) {
  return <div {...props} className="architect-messages" />;
}

export function DesignerWelcome({ title, description, children }: { title: string; description: string; children?: ReactNode }) {
  return <div className="architect-welcome">
    <div className="architect-hero-icon" aria-hidden="true"><Sparkles size={20} /></div>
    <h3>{title}</h3>
    <p>{description}</p>
    {children}
  </div>;
}

export function DesignerError({ children }: { children: ReactNode }) {
  return <div className="architect-error" role="alert">
    <CircleAlert size={16} aria-hidden="true" /><span>{children}</span>
  </div>;
}

export function DesignerSuggestions({ items, onSelect }: {
  items: { icon: ReactNode; label: string; hint: string; prompt: string }[];
  onSelect: (prompt: string) => void;
}) {
  return <div className="architect-quick">
    {items.map(({ icon, label, hint, prompt }) => <button key={label} type="button" className="architect-quick-btn"
      onClick={() => onSelect(prompt)}>
      <span className="architect-quick-icon" aria-hidden="true">{icon}</span>
      <span className="architect-quick-text"><strong>{label}</strong><small>{hint}</small></span>
      <ArrowUpRight size={14} className="architect-quick-arrow" aria-hidden="true" />
    </button>)}
  </div>;
}
