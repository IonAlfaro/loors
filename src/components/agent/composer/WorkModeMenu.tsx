/** Chooses how the agent works: chat, plan or agent. */

import { Check, ChevronUp } from "lucide-react";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";

export function WorkModeMenu({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const {
    workModeMenuRef,
    workModeButtonRef,
    workModeMenuOpen,
    workModeLabel,
    activeWorkMode,
    setPermMenuOpen,
    setWorkModeMenuOpen,
    WorkModeIcon,
    workModes,
    workMode,
    setWorkMode,
  } = ctx;
  return (
    <div className="effort-pop-wrap" ref={workModeMenuRef}>
      <button
        ref={workModeButtonRef}
        type="button"
        className={`composer-env-pill ${workModeMenuOpen ? "is-open" : ""}`}
        aria-label={`${workModeLabel}: ${activeWorkMode.label}`}
        aria-expanded={workModeMenuOpen}
        title={workModeLabel}
        onClick={() => {
          setPermMenuOpen(false);
          setWorkModeMenuOpen((open) => !open);
        }}
      >
        <WorkModeIcon size={12} />
        <span>{activeWorkMode.label}</span>
        <ChevronUp size={12} className="effort-pill-chev" />
      </button>
      {workModeMenuOpen && (
        <div className="effort-popover composer-work-mode-menu" role="group" aria-label={workModeLabel}>
          <div className="effort-popover-title">{workModeLabel}</div>
          {workModes.map(({ id, label, icon: Icon, description }) => (
            <button key={id} type="button" aria-pressed={id === workMode}
              className={`effort-pop-item ${id === workMode ? "active" : ""}`}
              onClick={() => {
                setWorkMode(id);
                setWorkModeMenuOpen(false);
                workModeButtonRef.current?.focus();
              }}>
              <Icon size={14} />
              <span className="effort-pop-item-text">
                <span className="effort-pop-item-label">{label}</span>
                <span className="effort-pop-item-desc">{description}</span>
              </span>
              {id === workMode && <Check size={12} />}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
