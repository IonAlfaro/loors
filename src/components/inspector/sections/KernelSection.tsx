

import type { InspectorCtx } from "../nodeView";

export function KernelSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Python code", "Código Python")}</span>
              <textarea rows={8} value={String(cfg.code ?? "")} placeholder="print(len(primes))"
                onChange={(e) => updateNodeConfig(node.id, { code: e.target.value })} />
              <small>{L("Supports {{variables}}. What it prints lands in {{stdout}}.", "Admite {{variables}}. Lo que imprima queda en {{stdout}}.")}</small>
            </label>
            <label className="field">
              <span>{L("Session name", "Nombre de sesión")}</span>
              <input type="text" value={String(cfg.session ?? "default")}
                onChange={(e) => updateNodeConfig(node.id, { session: e.target.value })} />
              <small>{L("Nodes with the same name share variables.", "Los nodos con el mismo nombre comparten variables.")}</small>
            </label>
            <label className="field">
              <span>{L("Docker image", "Imagen de Docker")}</span>
              <input type="text" value={String(cfg.dockerImage ?? "")} placeholder="python:3.12-slim"
                onChange={(e) => updateNodeConfig(node.id, { dockerImage: e.target.value })} />
              <small>{L("Runs in a throwaway container with no network and the project mounted. Leave empty to run on this machine.", "Corre en un contenedor desechable sin red y con el proyecto montado. Déjalo vacío para ejecutar en esta máquina.")}</small>
            </label>
            {!String(cfg.dockerImage ?? "").trim() && (
              <label className="check-inline">
                <input type="checkbox" checked={cfg.allowHost === true}
                  onChange={(e) => updateNodeConfig(node.id, { allowHost: e.target.checked })} />
                <span>{L("Run on this machine, without isolation", "Ejecutar en esta máquina, sin aislamiento")}</span>
              </label>
            )}
            {String(cfg.dockerImage ?? "").trim() && (
              <label className="check-inline">
                <input type="checkbox" checked={cfg.network === true}
                  onChange={(e) => updateNodeConfig(node.id, { network: e.target.checked })} />
                <span>{L("Allow network access", "Permitir acceso a la red")}</span>
              </label>
            )}
            <label className="field">
              <span>{L("Packages", "Paquetes")}</span>
              <textarea rows={2} value={String(cfg.packages ?? "")} placeholder={"numpy\npandas>=2"}
                onChange={(e) => updateNodeConfig(node.id, { packages: e.target.value })} />
              <small>{L("One per line. Installed once into the project (needs network that one time), then reused offline.", "Uno por línea. Se instalan una vez en el proyecto (necesita red esa vez) y después se reutilizan sin red.")}</small>
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.snapshot === true}
                onChange={(e) => updateNodeConfig(node.id, { snapshot: e.target.checked })} />
              <span>{L("Keep variables on disk (survive timeouts and restarts)", "Guardar variables en disco (sobreviven a timeouts y reinicios)")}</span>
            </label>
            <label className="field">
              <span>{L("Time limit per run (seconds)", "Tiempo límite por ejecución (segundos)")}</span>
              <input type="number" min={1} max={3600} value={Number(cfg.timeoutSec ?? 120)}
                onChange={(e) => updateNodeConfig(node.id, { timeoutSec: Number(e.target.value) })} />
            </label>
            <label className="check-inline">
              <input type="checkbox" checked={cfg.reset === true}
                onChange={(e) => updateNodeConfig(node.id, { reset: e.target.checked })} />
              <span>{L("Start the session afresh before running", "Reiniciar la sesión antes de ejecutar")}</span>
            </label>
          </>
    </>
  );
}
