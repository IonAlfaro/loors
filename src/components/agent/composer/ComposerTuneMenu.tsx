import { useEffect, useRef, useState } from "react";
import { Check, ChevronUp, Eye, Lock, Shield, Zap, type LucideIcon } from "lucide-react";
import { useI18n, type TranslationKey } from "../../../i18n";
import { tr } from "../../../translations/translate.ts";
import type { PermissionMode, ReasoningEffort } from "../../../types/graph";
import { useEffortChoice } from "../../chatActivity/ReasoningEffortSelect";

export interface WorkModeOption<Id extends string = string> {
  id: Id;
  label: string;
  description: string;
  icon: LucideIcon;
}

const PERMISSIONS: { id: PermissionMode; label: TranslationKey; desc: TranslationKey; icon: LucideIcon; tone?: string }[] = [
  { id: "read_only", label: "agent.permReadOnly", desc: "agent.permReadOnlyDesc", icon: Eye },
  { id: "ask", label: "agent.permAskBeforeActing", desc: "agent.permAskDesc", icon: Lock },
  { id: "auto_review", label: "agent.permAuto", desc: "agent.permAutoDesc", icon: Shield, tone: "u-accent-fg" },
  { id: "full_auto", label: "agent.permTurbo", desc: "agent.permTurboDesc", icon: Zap, tone: "u-warning" },
];

/** How the agent works on the next message: one button that says it, one menu to change it. */
export function ComposerTuneMenu<Id extends string>({ workMode, workModes, onWorkMode, effort, modelPath, onEffort, permission, pendingPermission, onPermission }: {
  workMode: Id;
  workModes: readonly WorkModeOption<Id>[];
  onWorkMode: (mode: Id) => void;
  effort: ReasoningEffort;
  modelPath: string;
  onEffort: (effort: ReasoningEffort) => void;
  permission: PermissionMode;
  /** Chosen while a response runs; shown in place of `permission` until it is applied. */
  pendingPermission?: PermissionMode | null;
  onPermission: (mode: PermissionMode) => void;
}) {
  const { locale, t } = useI18n();
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const { options: efforts, current: currentEffort, hint: effortHint } = useEffortChoice(effort, modelPath, onEffort);

  useEffect(() => {
    if (!open) return;
    const onDown = (event: MouseEvent) => {
      if (!wrapRef.current?.contains(event.target as Node)) setOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      setOpen(false);
      buttonRef.current?.focus();
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const title = tr(locale, "Effort, mode and permissions");
  const modeLabel = tr(locale, "Work mode");
  const effortLabel = tr(locale, "Reasoning effort");
  const permissionLabel = t("agent.localPermissions");
  const mode = workModes.find((option) => option.id === workMode) ?? workModes[0];
  const shownPermission = PERMISSIONS.find((option) => option.id === (pendingPermission ?? permission)) ?? PERMISSIONS[1];
  const ModeIcon = mode.icon;
  const PermissionIcon = shownPermission.icon;
  const summary = [
    `${modeLabel}: ${mode.label}`,
    `${effortLabel}: ${currentEffort?.label ?? effortHint}`,
    `${permissionLabel}: ${t(shownPermission.label)}${pendingPermission ? ` (${t("agent.permPendingShort")})` : ""}`,
  ].join(". ");

  return (
    <div className="effort-pop-wrap" ref={wrapRef}>
      <button
        ref={buttonRef}
        type="button"
        className={`composer-env-pill composer-tune-btn ${open ? "is-open" : ""}`}
        aria-label={summary}
        aria-haspopup="dialog"
        aria-expanded={open}
        title={pendingPermission ? t("agent.permPendingTip") : title}
        onClick={() => setOpen((value) => !value)}
      >
        <ModeIcon size={14} aria-hidden="true" />
        <span>{mode.label}</span>
        {currentEffort && <span className="composer-tune-effort">{currentEffort.label}</span>}
        <PermissionIcon size={14} aria-hidden="true" className={`composer-tune-perm ${shownPermission.tone ?? ""}`} />
        <span>{t(shownPermission.label)}</span>
        {pendingPermission && <span className="composer-tune-pending">({t("agent.permPendingShort")})</span>}
        <ChevronUp size={12} className="effort-pill-chev" aria-hidden="true" />
      </button>

      {open && (
        <div className="effort-popover composer-tune-pop" role="dialog" aria-label={title}>
          <section role="group" aria-label={modeLabel}>
            <div className="composer-tune-head">
              <span className="effort-popover-title">{modeLabel}</span>
              <span className="composer-tune-note">{mode.description}</span>
            </div>
            <div className="composer-tune-options">
              {workModes.map(({ id, label, icon: Icon }) => (
                <button key={id} type="button" aria-pressed={id === mode.id} onClick={() => onWorkMode(id)}>
                  <Icon size={14} aria-hidden="true" />
                  {label}
                </button>
              ))}
            </div>
          </section>

          <section role="group" aria-label={effortLabel}>
            <div className="composer-tune-head">
              <span className="effort-popover-title">{effortLabel}</span>
              <span className="composer-tune-note">{currentEffort?.desc ?? effortHint}</span>
            </div>
            {efforts.length > 0 && (
              <div className="composer-tune-options">
                {efforts.map((option) => (
                  <button key={option.id} type="button" aria-pressed={option.id === currentEffort?.id} title={option.desc} onClick={() => onEffort(option.id)}>
                    {option.label}
                  </button>
                ))}
              </div>
            )}
          </section>

          <section role="group" aria-label={permissionLabel}>
            <div className="effort-popover-title">{permissionLabel}</div>
            {PERMISSIONS.map(({ id, label, desc, icon: Icon, tone }) => {
              const active = id === shownPermission.id;
              return (
                <button key={id} type="button" aria-pressed={active} className={`effort-pop-item ${active ? "active" : ""}`} onClick={() => onPermission(id)}>
                  <Icon size={14} aria-hidden="true" className={tone} />
                  <span className="effort-pop-item-text">
                    <span className="effort-pop-item-label">{t(label)}</span>
                    <span className="effort-pop-item-desc">{t(desc)}</span>
                  </span>
                  {active && <Check size={12} aria-hidden="true" className="u-accent-fg" />}
                </button>
              );
            })}
            {pendingPermission && <p className="composer-tune-note is-pending" role="status">{t("agent.permPendingTip")}</p>}
          </section>
        </div>
      )}
    </div>
  );
}
