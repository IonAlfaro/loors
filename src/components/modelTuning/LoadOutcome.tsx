import { useEffect, useRef, useState } from "react";
import { useGraphStore } from "../../store/useGraphStore";
import { smallerContext, type LoadFailure } from "./loadFailure";
import type { useModelTuningState } from "./useModelTuningState";

type State = ReturnType<typeof useModelTuningState>;

/** How the reload is going, over the buttons of the sheet. */
export function LoadProgress({ L }: Pick<State, "L">) {
  const progress = useGraphStore((s) => s.modelLoadProgress);
  // The backend announces it once, before the usual loading steps.
  const [restoring, setRestoring] = useState(false);
  useEffect(() => {
    if (progress?.message === "Restoring previous model") setRestoring(true);
  }, [progress]);
  const percent = progress?.percent ?? null;
  const label = restoring
    ? L("It did not load. Bringing back the previous model…", "No se ha podido cargar. Recuperando el modelo anterior…")
    : progress?.stage === "unloading"
      ? L("Freeing the memory of the current model…", "Liberando la memoria del modelo actual…")
      : L("Loading the model…", "Cargando el modelo…");
  return (
    <div className="sheet-load-progress">
      <span role="status">{label}</span>
      <div className="topbar-load-track">
        <div className="topbar-load-fill" style={{ width: `${Math.max(4, percent ?? 4)}%` }} />
      </div>
      <span>{L("You can close this window; it keeps loading.", "Puedes cerrar esta ventana; la carga continúa.")}</span>
    </div>
  );
}

/** Why the model did not load, what is running now and what to do about it. */
export function LoadFailureNotice({ failure, s }: { failure: LoadFailure; s: State }) {
  const { L, locale, maxModelCtx, patch } = s;
  const ref = useRef<HTMLDivElement>(null);
  // The sheet may be scrolled down to the setting that was changed.
  useEffect(() => ref.current?.scrollIntoView?.({ block: "nearest" }), [failure]);
  const memory = failure.kind === "memory";
  const unsaved = failure.kind === "unsaved";
  const smaller = memory ? smallerContext(maxModelCtx) : null;
  return (
    <div className="sheet-status sheet-load-failure" role="alert" ref={ref}>
      <strong>
        {memory
          ? L("Not enough memory to load the model with these settings", "No hay memoria suficiente para cargar el modelo con estos ajustes")
          : unsaved
            ? L("The model loaded, but its settings were not saved", "El modelo se ha cargado, pero sus ajustes no se han guardado")
            : L("The model did not load with these settings", "El modelo no se ha podido cargar con estos ajustes")}
      </strong>
      {memory && (
        <p>{L("Reduce the context, compress the KV cache or close other programs, and try again.", "Reduce el contexto, comprime la caché KV o cierra otros programas y vuelve a intentarlo.")}</p>
      )}
      {failure.previous === "restored" && (
        <p>{L("The model that was loaded before is running again, with the settings it had.", "Vuelve a estar en marcha el modelo que había antes, con los ajustes que tenía.")}</p>
      )}
      {failure.previous === "lost" && (
        <p>{L("The previous model could not be brought back either: no model is loaded now.", "Tampoco se ha podido recuperar el modelo anterior: ahora no hay ninguno cargado.")}</p>
      )}
      {!unsaved && (
        <p>{L("The settings you tried are still below, not saved.", "Los ajustes que has probado siguen abajo, sin guardar.")}</p>
      )}
      {smaller && (
        <button type="button" className="btn-secondary" disabled={s.saving} onClick={() => patch({ contextSize: smaller })}>
          {L(`Lower the context to ${smaller.toLocaleString(locale)}`, `Bajar el contexto a ${smaller.toLocaleString(locale)}`)}
        </button>
      )}
      <details>
        <summary>{L("Technical details", "Detalles técnicos")}</summary>
        <pre>{failure.detail}</pre>
      </details>
    </div>
  );
}
