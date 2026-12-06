import { Sparkles } from "lucide-react";


import type { InspectorCtx } from "../nodeView";

export function SkillSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeTitle, updateNodeConfig, discoveredSkills, handleScanSkills, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Load mode", "Modo de carga")}</span>
              <select
                value={String(cfg.mode ?? "inject")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { mode: e.target.value })
                }
              >
                <option value="inject">
                  Inyectar en system prompt (siempre activa)
                </option>
                <option value="on_demand">
                  Bajo demanda (expone tool load_skill — ahorra contexto)
                </option>
              </select>
            </label>
            <label className="field">
              <span>{L("Path to SKILL.md (optional if using inline)", "Ruta a SKILL.md (opcional si usas inline)")}</span>
              <input
                type="text"
                placeholder="Ej: .loors/skills/android-tdd/SKILL.md"
                value={String(cfg.skillPath ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { skillPath: e.target.value })
                }
              />
            </label>
            <button
              type="button"
              className="btn-secondary"
              onClick={handleScanSkills}
            >
              <Sparkles size={14} />
              <span>Detectar Skills (global y workspace)</span>
            </button>
            {discoveredSkills !== null && (
              <div className="scanned-models">
                {discoveredSkills.length === 0 ? (
                  <div className="hw-note">
                    No se encontraron SKILL.md en{" "}
                    <code>%LOCALAPPDATA%/loors/skills</code> ni en{" "}
                    <code>.loors/skills</code>, <code>.agents/skills</code> o{" "}
                    <code>.claude/skills</code>.
                  </div>
                ) : (
                  discoveredSkills.map((sk) => (
                    <button
                      key={sk.path}
                      type="button"
                      className="model-pick"
                      onClick={() => {
                        updateNodeTitle(node.id, `Skill: ${sk.name}`);
                        updateNodeConfig(node.id, {
                          skillPath: sk.path,
                          description: sk.description,
                        });
                      }}
                    >
                      <span className="model-pick-name">{sk.name}</span>
                      <span className="model-pick-size">{sk.source}</span>
                    </button>
                  ))
                )}
              </div>
            )}
            <label className="field">
              <span>{L("Inline instructions (if not using a SKILL.md file)", "Instrucciones inline (si no usas archivo SKILL.md)")}</span>
              <textarea
                rows={5}
                placeholder={L("Write rules, conventions, or step-by-step instructions...", "Escribe reglas, convenciones o pasos paso a paso...")}
                value={String(cfg.inlineInstructions ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, {
                    inlineInstructions: e.target.value,
                  })
                }
              />
            </label>
          </>
    </>
  );
}
