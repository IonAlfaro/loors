import { useEffect, useState } from "react";
import { invoke } from "../lib/bridge";

function readLog() {
  return invoke<[boolean, string[]]>("read_diagnostics");
}

export function DiagnosticsPanel({ spanish }: { spanish: boolean }) {
  const [snapshot, setSnapshot] = useState<[boolean, string[]]>();
  const [error, setError] = useState(false);
  const [filter, setFilter] = useState("ALL");

  async function refresh(debug?: boolean) {
    try {
      if (debug !== undefined) await invoke("set_diagnostic_debug", { enabled: debug });
      setSnapshot(await readLog());
      setError(false);
    } catch {
      setError(true);
    }
  }

  useEffect(() => {
    void readLog().then(setSnapshot).catch(() => setError(true));
  }, []);

  const lines = snapshot?.[1].filter((line) => filter === "ALL" || line.split(" ", 2)[1] === filter);
  return (
    <section>
      <h3>{spanish ? "Registro de la aplicación" : "Application log"}</h3>
      <p>{spanish ? "Hasta 250 eventos recientes de los últimos siete días." : "Up to 250 recent events from the past seven days."}</p>
      <label>
        <input type="checkbox" checked={snapshot?.[0] ?? false} disabled={!snapshot}
          onChange={(event) => void refresh(event.target.checked)} />
        {spanish ? "Activar DEBUG en esta ejecución" : "Enable DEBUG for this run"}
      </label>
      {" "}
      <select aria-label={spanish ? "Nivel" : "Level"} value={filter} onChange={(event) => setFilter(event.target.value)}>
        <option value="ALL">{spanish ? "Todos los niveles" : "All levels"}</option>
        {["ERROR", "WARN", "INFO", "DEBUG"].map((level) => <option key={level}>{level}</option>)}
      </select>
      {" "}
      <button type="button" className="btn" onClick={() => void refresh()}>
        {spanish ? "Actualizar" : "Refresh"}
      </button>
      {error && <p role="alert">{spanish ? "No se pudo acceder al registro." : "The log could not be accessed."}</p>}
      <pre tabIndex={0} style={{ maxHeight: "50vh", overflow: "auto", whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
        {lines?.length ? lines.join("\n") : spanish ? "Sin eventos para este nivel." : "No events at this level."}
      </pre>
    </section>
  );
}