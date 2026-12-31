import { useEffect, useRef, useState } from "react";
import { detectModelReasoningCaps, type ReasoningEffort } from "../../types/graph";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../../i18n";
import { Brain, Check, ChevronUp } from "lucide-react";
import { tr } from "../../translations/translate.ts";

export type EffortLevel = ReasoningEffort;

export const EFFORT_ORDER: EffortLevel[] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

export const EFFORT_TEXT: Record<EffortLevel, { es: [string, string]; en: [string, string] }> = {
  off: { es: ["Sin thinking", "Respuesta directa y rápida"], en: ["No thinking", "Direct, fast reply"] },
  minimal: { es: ["Mínimo", "Casi sin razonar"], en: ["Minimal", "Barely reasons"] },
  low: { es: ["Bajo", "Razonamiento breve"], en: ["Low", "Brief reasoning"] },
  medium: { es: ["Medio", "Equilibrado"], en: ["Medium", "Balanced"] },
  high: { es: ["Alto", "Razonamiento profundo"], en: ["High", "Deep reasoning"] },
  xhigh: { es: ["Muy alto", "Razonamiento máximo del modelo"], en: ["Extra high", "The model's deepest reasoning"] },
  max: { es: ["Máximo", "Sin límite de razonamiento"], en: ["Max", "No reasoning limit"] },
};

export interface ReasoningCapsInfo {
  supported: boolean;
  levels: EffortLevel[];
  canDisable: boolean;
  /** Read from the model's own chat template; otherwise a guess from its name. */
  fromModel: boolean;
}

export const reasoningCapsCache = new Map<string, ReasoningCapsInfo | null>();

/** What the model really offers (read from its chat template), or null while unknown. */
export function useReasoningCaps(modelPath: string): ReasoningCapsInfo | null {
  const [caps, setCaps] = useState<ReasoningCapsInfo | null>(() => reasoningCapsCache.get(modelPath) ?? null);
  useEffect(() => {
    if (!modelPath) {
      setCaps(null);
      return;
    }
    if (reasoningCapsCache.has(modelPath)) {
      setCaps(reasoningCapsCache.get(modelPath) ?? null);
      return;
    }
    let cancelled = false;
    setCaps(null);
    invoke<{ supported: boolean; levels: string[]; canDisable: boolean } | null>("get_reasoning_caps", { modelPath })
      .then((found) => {
        const info = found
          ? {
              supported: found.supported,
              levels: EFFORT_ORDER.filter((id) => id !== "off" && found.levels.includes(id)),
              canDisable: found.canDisable,
              fromModel: true,
            }
          : null;
        reasoningCapsCache.set(modelPath, info);
        if (!cancelled) setCaps(info);
      })
      .catch(() => {
        // Cloud models and plain browser previews have no local template. Not remembered: a local
        // model that failed once is asked about again.
      });
    return () => {
      cancelled = true;
    };
  }, [modelPath]);
  return caps;
}

/** The offered level closest to `value`, preferring the lower one on a tie. */
export function nearestEffort(value: EffortLevel, offered: EffortLevel[]): EffortLevel {
  if (offered.includes(value)) return value;
  const rank = EFFORT_ORDER.indexOf(value);
  return [...offered].sort((a, b) => {
    const da = Math.abs(EFFORT_ORDER.indexOf(a) - rank);
    const db = Math.abs(EFFORT_ORDER.indexOf(b) - rank);
    return da - db || EFFORT_ORDER.indexOf(a) - EFFORT_ORDER.indexOf(b);
  })[0] ?? value;
}

/** The levels to offer for a model, the one in use and a word on where they come from. */
export function useEffortChoice(value: ReasoningEffort, modelPath: string, onChange: (next: ReasoningEffort) => void) {
  const { locale } = useI18n();
  const modelCaps = useReasoningCaps(modelPath);
  const guess = modelPath
    ? detectModelReasoningCaps(modelPath, locale)
    : { supported: true, allowOff: true, hint: "" };
  // The model's own template wins. Without one (cloud, unreadable file) fall back to the name
  // guess and keep the selector available so new models can still be tuned.
  const caps: ReasoningCapsInfo = modelCaps ?? {
    supported: true,
    levels: ["low", "medium", "high"],
    canDisable: guess.supported ? guess.allowOff : true,
    fromModel: false,
  };
  const noReasoning = caps.fromModel && !caps.supported;
  const offered: EffortLevel[] = noReasoning
    ? []
    : [...(caps.canDisable ? (["off"] as EffortLevel[]) : []), ...caps.levels];
  const effectiveValue = offered.length > 0 ? nearestEffort(value, offered) : value;
  const visibleOptions = offered.map((id) => ({ id, label: EFFORT_TEXT[id][locale][0], short: EFFORT_TEXT[id][locale][0], desc: EFFORT_TEXT[id][locale][1] }));
  const current = visibleOptions.find((o) => o.id === effectiveValue);
  const hint = noReasoning
    ? tr(locale, "This model has no reasoning mode")
    : caps.fromModel
      ? tr(locale, "Levels the model offers")
      : guess.hint;

  // Keep the stored choice valid for the model that is loaded now.
  useEffect(() => {
    if (modelCaps && offered.length > 0 && effectiveValue !== value) onChange(effectiveValue);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [modelCaps, effectiveValue, value]);

  return { noReasoning, options: visibleOptions, current, effectiveValue, hint };
}

export function ReasoningEffortSelect({
  value,
  onChange,
  modelPath = "",
  disabled = false,
  showLabel = false,
}: {
  value: ReasoningEffort;
  onChange: (next: ReasoningEffort) => void;
  modelPath?: string;
  disabled?: boolean;
  showLabel?: boolean;
}) {
  const { locale } = useI18n();
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const effortLabel = tr(locale, "Reasoning effort");
  const { noReasoning, options: visibleOptions, current, effectiveValue, hint } = useEffortChoice(value, modelPath, onChange);

  if (noReasoning) {
    return (
      <div className="effort-pop-wrap">
        <button type="button" disabled className="effort-pill-btn is-off" aria-label={`${effortLabel}: ${hint}`} title={hint}>
          <Brain size={12} />
          <span>{tr(locale, "No reasoning")}</span>
        </button>
      </div>
    );
  }
  const shown = current ?? visibleOptions[0];

  return (
    <div className="effort-pop-wrap" ref={wrapRef}>
      <button
        type="button"
        disabled={disabled}
        className={`effort-pill-btn ${effectiveValue === "off" ? "is-off" : ""} ${open ? "is-open" : ""}`}
        aria-label={`${effortLabel}: ${shown.label}`}
        aria-expanded={open}
        title={`${effortLabel}: ${shown.label}${hint ? ` (${hint})` : ""}`}
        onClick={() => setOpen((v) => !v)}
      >
        <Brain size={12} />
        <span>{showLabel ? `${tr(locale, "Reasoning")} · ${shown.short}` : shown.short}</span>
        <ChevronUp size={12} className="effort-pill-chev" />
      </button>

      {open && (
        <div className="effort-popover" role="menu">
          <div className="effort-popover-title">{effortLabel}</div>
          {visibleOptions.map((opt) => {
            const active = opt.id === effectiveValue;
            return (
              <button
                key={opt.id}
                type="button"
                role="menuitem"
                className={`effort-pop-item ${active ? "active" : ""}`}
                onClick={() => {
                  onChange(opt.id);
                  setOpen(false);
                }}
              >
                <div className="effort-pop-item-text">
                  <span className="effort-pop-item-label">{opt.label}</span>
                  <span className="effort-pop-item-desc">{opt.desc}</span>
                </div>
                {active && <Check size={12} className="u-accent-fg u-shrink-0" />}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}
