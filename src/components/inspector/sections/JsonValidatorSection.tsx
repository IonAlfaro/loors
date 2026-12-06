

import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function JsonValidatorSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{locale === "es" ? "Fuente a validar" : "Source to validate"}</span>
              <input
                type="text"
                value={String(cfg.sourceTemplate ?? "{{agent_output}}")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { sourceTemplate: e.target.value })
                }
              />
              <VarInserter
                onInsert={(tok) =>
                  updateNodeConfig(node.id, { sourceTemplate: tok })
                }
              />
            </label>
            <label className="field">
              <span>{locale === "es" ? "Tipo JSON esperado" : "Expected JSON type"}</span>
              <select
                value={String(cfg.expectType ?? "object")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { expectType: e.target.value })
                }
              >
                <option value="object">Object {"{...}"}</option>
                <option value="array">Array {"[...]"}</option>
                <option value="any">Any valid JSON</option>
              </select>
            </label>
            <label className="field">
              <span>{locale === "es" ? "Claves obligatorias (separadas por comas)" : "Required keys (comma-separated)"}</span>
              <input
                type="text"
                placeholder="title, summary, url"
                value={String(cfg.requiredKeys ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { requiredKeys: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Value checks (JSON array)", "Comprobaciones de valores (array JSON)")}</span>
              <textarea
                rows={5}
                placeholder={'[{"field":"supplier.nif","check":"spanish_id"},{"check":"sum","fields":["base","iva"],"equals":"total"}]'}
                value={String(cfg.rules ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { rules: e.target.value })}
              />
              <small>{L("Checks: required, spanish_id, nif, nie, cif, iban, luhn, date, number, range, regex, enum, email, sum. A failed check takes the invalid port; {{judge_reason}} lists what failed.", "Comprobaciones: required, spanish_id, nif, nie, cif, iban, luhn, date, number, range, regex, enum, email, sum. Si falla alguna, sale por «invalid» y {{judge_reason}} dice cuál.")}</small>
            </label>
          </>
    </>
  );
}
