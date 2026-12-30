/** Inspector section of the node that transforms data. */



import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function DataTransformSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
          const fields = Array.isArray(cfg.fields) ? cfg.fields : [];
          const updateFields = (next: unknown[]) => updateNodeConfig(node.id, { fields: next });
          return (
            <>
              <label className="field">
                <span>{L("JSON source")}</span>
                <textarea
                  rows={2}
                  value={String(cfg.sourceTemplate ?? "{{agent_output}}")}
                  onChange={(e) => updateNodeConfig(node.id, { sourceTemplate: e.target.value })}
                />
              </label>
              <VarInserter onInsert={(token) => updateNodeConfig(node.id, { sourceTemplate: token })} />
              <label className="field">
                <span>{L("Root path (JSON Pointer)")}</span>
                <input
                  placeholder="/results"
                  value={String(cfg.rootPointer ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { rootPointer: e.target.value })}
                />
              </label>
              <p>{L("Leave the root path blank to use the entire input. Field rules apply to each item when the selected value is a list.")}</p>
              {fields.map((field, index) => (
                <div key={index} style={{ display: "grid", gridTemplateColumns: "minmax(0, 1fr) minmax(0, 1fr) auto", alignItems: "end", gap: 8 }}>
                  <label className="field">
                    <span>{L("Field path")}</span>
                    <input
                      placeholder="/title"
                      value={String(field?.pointer ?? "")}
                      onChange={(e) => updateFields(fields.map((entry, i) =>
                        i === index ? { ...entry, pointer: e.target.value } : entry))}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Output name")}</span>
                    <input
                      placeholder="title"
                      value={String(field?.name ?? "")}
                      onChange={(e) => updateFields(fields.map((entry, i) =>
                        i === index ? { ...entry, name: e.target.value } : entry))}
                    />
                  </label>
                  <button
                    type="button"
                    className="var-chip"
                    aria-label={L("Remove field {value}", { value: index + 1 })}
                    onClick={() => updateFields(fields.filter((_, i) => i !== index))}
                  >×</button>
                </div>
              ))}
              <button type="button" className="var-chip" onClick={() => updateFields([...fields, { pointer: "", name: "" }])}>
                {L("Add field")}
              </button>
            </>
          );
}
