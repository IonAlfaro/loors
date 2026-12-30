/** Inspector section of the skill node. */

import { Sparkles } from "lucide-react";
import { RichText } from "../../RichText";
import type { InspectorCtx } from "../nodeView";

export function SkillSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeTitle, updateNodeConfig, discoveredSkills, handleScanSkills, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Load mode")}</span>
              <select
                value={String(cfg.mode ?? "inject")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { mode: e.target.value })
                }
              >
                <option value="inject">
                  {L("Inject into the system prompt (always active)")}
                </option>
                <option value="on_demand">
                  {L("On demand (adds the load_skill tool — saves context)")}
                </option>
              </select>
            </label>
            <label className="field">
              <span>{L("Path to SKILL.md (optional if using inline)")}</span>
              <input
                type="text"
                placeholder={L("e.g. .loors/skills/android-tdd/SKILL.md")}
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
              <span>{L("Find skills (global and workspace)")}</span>
            </button>
            {discoveredSkills !== null && (
              <div className="scanned-models">
                {discoveredSkills.length === 0 ? (
                  <div className="hw-note">
                    <RichText text={L("No SKILL.md found in <code>%LOCALAPPDATA%/loors/skills</code>, <code>.loors/skills</code>, <code>.agents/skills</code> or <code>.claude/skills</code>.")} />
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
              <span>{L("Inline instructions (if not using a SKILL.md file)")}</span>
              <textarea
                rows={5}
                placeholder={L("Write rules, conventions, or step-by-step instructions...")}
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
