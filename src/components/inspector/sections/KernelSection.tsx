import { useCallback, useEffect, useState } from "react";
import { invoke } from "../../../lib/bridge";
import type { InspectorCtx } from "../nodeView";

type PyInterpreter = { kind: string; label: string; path: string; version: string };
type Environment = "docker" | "venv" | "existing" | "system";

/** A workflow from before the `environment` setting: an image means Docker, else this machine. */
function environmentOf(cfg: Record<string, unknown>): Environment {
  const chosen = String(cfg.environment ?? "");
  if (chosen === "docker" || chosen === "venv" || chosen === "existing" || chosen === "system") return chosen;
  if (String(cfg.dockerImage ?? "").trim()) return "docker";
  return cfg.allowHost === true ? "system" : "docker";
}

export function KernelSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node, nodes } = ctx;
  const environment = environmentOf(cfg);
  const workspace = String(
    (cfg.workspace as string | undefined) || nodes.find((n) => n.data.kind === "task_input")?.data.config.workspace || "",
  );
  const [found, setFound] = useState<PyInterpreter[] | null>(null);
  const [detecting, setDetecting] = useState(false);
  const [notice, setNotice] = useState("");
  const [newName, setNewName] = useState("");
  const [base, setBase] = useState("");
  const [creating, setCreating] = useState(false);

  const detect = useCallback(async () => {
    setDetecting(true);
    setNotice("");
    try {
      setFound(await invoke<PyInterpreter[]>("detect_python_environments", { workspace }));
    } catch (error) {
      setFound([]);
      setNotice(String(error));
    } finally {
      setDetecting(false);
    }
  }, [workspace]);

  useEffect(() => {
    if (environment !== "docker" && found === null && !detecting) void detect();
  }, [environment, found, detecting, detect]);

  const set = (patch: Record<string, unknown>) => updateNodeConfig(node.id, patch);
  const managed = (found ?? []).filter((p) => p.kind === "managed");
  const system = (found ?? []).filter((p) => p.kind === "system");
  const existing = (found ?? []).filter((p) => p.kind !== "managed");
  const baseChoice = base || system[0]?.path || "";
  const venvName = String(cfg.venvName ?? "");

  const create = async () => {
    setCreating(true);
    setNotice("");
    try {
      const made = await invoke<PyInterpreter>("create_python_environment", { base: baseChoice, name: newName.trim() });
      setNewName("");
      await detect();
      set({ venvName: made.path.replace(/\\/g, "/").split("/").slice(-3, -2)[0] });
      setNotice(L("Environment created.", "Entorno creado."));
    } catch (error) {
      setNotice(String(error));
    } finally {
      setCreating(false);
    }
  };

  return (
    <>
      <label className="field">
        <span>{L("Python code", "Código Python")}</span>
        <textarea rows={8} value={String(cfg.code ?? "")} placeholder="print(len(primes))"
          onChange={(e) => set({ code: e.target.value })} />
        <small>{L("Supports {{variables}}. What it prints lands in {{stdout}}.", "Admite {{variables}}. Lo que imprima queda en {{stdout}}.")}</small>
      </label>
      <label className="field">
        <span>{L("Session name", "Nombre de sesión")}</span>
        <input type="text" value={String(cfg.session ?? "default")}
          onChange={(e) => set({ session: e.target.value })} />
        <small>{L("Nodes with the same name share variables.", "Los nodos con el mismo nombre comparten variables.")}</small>
      </label>

      <label className="field">
        <span>{L("Where Python runs", "Dónde se ejecuta Python")}</span>
        <select value={environment} onChange={(e) => {
          const next = e.target.value as Environment;
          set({ environment: next, allowHost: next !== "docker", ...(next === "docker" && !String(cfg.dockerImage ?? "").trim() ? { dockerImage: "python:3.12-slim" } : {}) });
        }}>
          <option value="docker">{L("Docker container (isolated)", "Contenedor Docker (aislado)")}</option>
          <option value="venv">{L("Loors environment (virtual env, kept apart)", "Entorno de Loors (venv aparte)")}</option>
          <option value="existing">{L("An environment of mine (venv, conda…)", "Un entorno mío (venv, conda…)")}</option>
          <option value="system">{L("The Python of this computer", "El Python de este equipo")}</option>
        </select>
        {environment === "docker" ? (
          <small>{L("Needs Docker running. Throwaway container, project mounted, no network.", "Necesita Docker en marcha. Contenedor desechable, con el proyecto montado y sin red.")}</small>
        ) : (
          <small>{L("Runs on this computer, without isolation: the code can reach your files.", "Se ejecuta en este equipo, sin aislamiento: el código puede acceder a tus archivos.")}</small>
        )}
      </label>

      {environment === "docker" && (
        <>
          <label className="field">
            <span>{L("Docker image", "Imagen de Docker")}</span>
            <input type="text" value={String(cfg.dockerImage ?? "")} placeholder="python:3.12-slim"
              onChange={(e) => set({ dockerImage: e.target.value })} />
          </label>
          <label className="check-inline">
            <input type="checkbox" checked={cfg.network === true}
              onChange={(e) => set({ network: e.target.checked })} />
            <span>{L("Allow network access", "Permitir acceso a la red")}</span>
          </label>
        </>
      )}

      {environment === "venv" && (
        <>
          <label className="field">
            <span>{L("Loors environment", "Entorno de Loors")}</span>
            <select value={venvName} onChange={(e) => set({ venvName: e.target.value })}>
              <option value="">{L("Choose…", "Elige…")}</option>
              {managed.map((p) => {
                const name = p.path.replace(/\\/g, "/").split("/").slice(-3, -2)[0];
                return <option key={p.path} value={name}>{p.label}</option>;
              })}
            </select>
            <small>{L("Created by Loors outside your projects, so your own Python stays clean. Packages you list below are installed into it.", "Lo crea Loors fuera de tus proyectos, así tu Python queda limpio. Los paquetes que pongas abajo se instalan en él.")}</small>
          </label>
          <div className="field">
            <span>{L("New environment", "Nuevo entorno")}</span>
            <input type="text" value={newName} placeholder={L("name, e.g. analysis", "nombre, p. ej. analisis")}
              onChange={(e) => setNewName(e.target.value)} />
            <select value={baseChoice} onChange={(e) => setBase(e.target.value)} aria-label={L("Python to build it from", "Python con el que crearlo")}>
              {system.length === 0 && <option value="">{L("No Python found on this computer", "No se encontró Python en este equipo")}</option>}
              {system.map((p) => <option key={p.path} value={p.path}>{p.label}</option>)}
            </select>
            <button type="button" className="btn-secondary" disabled={creating || !newName.trim() || !baseChoice} onClick={() => void create()}>
              {creating ? L("Creating…", "Creando…") : L("Create environment", "Crear entorno")}
            </button>
          </div>
        </>
      )}

      {environment === "existing" && (
        <label className="field">
          <span>{L("Environment", "Entorno")}</span>
          <select value={existing.some((p) => p.path === cfg.interpreter) ? String(cfg.interpreter) : ""}
            onChange={(e) => e.target.value && set({ interpreter: e.target.value })}>
            <option value="">{L("Choose…", "Elige…")}</option>
            {existing.map((p) => <option key={p.path} value={p.path}>{p.label}</option>)}
          </select>
          <input type="text" value={String(cfg.interpreter ?? "")} placeholder={L("or the path of its Python", "o la ruta de su Python")}
            onChange={(e) => set({ interpreter: e.target.value })} />
          <small>{L("Finds virtual environments in the project (.venv, venv) and conda environments. Packages you list below go to the project, not into your environment.", "Encuentra los entornos virtuales del proyecto (.venv, venv) y los de conda. Los paquetes que pongas abajo van al proyecto, no a tu entorno.")}</small>
        </label>
      )}

      {environment === "system" && (
        <label className="field">
          <span>{L("Python", "Python")}</span>
          <select value={String(cfg.interpreter ?? "")} onChange={(e) => set({ interpreter: e.target.value })}>
            <option value="">{L("The one on the PATH", "El que esté en el PATH")}</option>
            {system.map((p) => <option key={p.path} value={p.path}>{p.label}</option>)}
          </select>
        </label>
      )}

      {environment !== "docker" && (
        <div className="field">
          <button type="button" className="btn-secondary" disabled={detecting} onClick={() => void detect()}>
            {detecting ? L("Looking for Python…", "Buscando Python…") : L("Detect again", "Detectar de nuevo")}
          </button>
          {found !== null && found.length === 0 && !detecting && (
            <small>{L("No Python found. Install Python, or use a Docker container.", "No se encontró Python. Instala Python o usa un contenedor Docker.")}</small>
          )}
        </div>
      )}
      {notice && <small role="status">{notice}</small>}

      <label className="field">
        <span>{L("Packages", "Paquetes")}</span>
        <textarea rows={2} value={String(cfg.packages ?? "")} placeholder={"numpy\npandas>=2"}
          onChange={(e) => set({ packages: e.target.value })} />
        <small>{L("One per line. Installed once (needs network that one time), then reused.", "Uno por línea. Se instalan una vez (necesita red esa vez) y después se reutilizan.")}</small>
      </label>
      <label className="check-inline">
        <input type="checkbox" checked={cfg.snapshot === true}
          onChange={(e) => set({ snapshot: e.target.checked })} />
        <span>{L("Keep variables on disk (survive timeouts and restarts)", "Guardar variables en disco (sobreviven a timeouts y reinicios)")}</span>
      </label>
      <label className="field">
        <span>{L("Time limit per run (seconds)", "Tiempo límite por ejecución (segundos)")}</span>
        <input type="number" min={1} max={3600} value={Number(cfg.timeoutSec ?? 120)}
          onChange={(e) => set({ timeoutSec: Number(e.target.value) })} />
      </label>
      <label className="check-inline">
        <input type="checkbox" checked={cfg.reset === true}
          onChange={(e) => set({ reset: e.target.checked })} />
        <span>{L("Start the session afresh before running", "Reiniciar la sesión antes de ejecutar")}</span>
      </label>
    </>
  );
}
