/** Inspector section of the node that checks JSON. */



import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";
import { tr } from "../../../translations/translate.ts";

export function JsonValidatorSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{tr(locale, "Source to validate")}</span>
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
              <span>{tr(locale, "Expected JSON type")}</span>
              <select
                value={String(cfg.expectType ?? "object")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { expectType: e.target.value })
                }
              >
                <option value="object">{tr(locale, "Object")} {"{...}"}</option>
                <option value="array">{tr(locale, "Array")} {"[...]"}</option>
                <option value="any">{tr(locale, "Any valid JSON")}</option>
              </select>
            </label>
            <label className="field">
              <span>{tr(locale, "Required keys (comma-separated)")}</span>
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
              <span>{L("Value checks (JSON array)")}</span>
              <textarea
                rows={5}
                placeholder={'[{"field":"supplier.nif","check":"spanish_id"},{"check":"sum","fields":["base","iva"],"equals":"total"}]'}
                value={String(cfg.rules ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { rules: e.target.value })}
              />
              <small>{L("Checks: required, spanish_id, nif, nie, cif, iban, luhn, date, number, range, regex, enum, email, sum. A failed check takes the invalid port; {{judge_reason}} lists what failed.")}</small>
            </label>
          </>
    </>
  );
}
