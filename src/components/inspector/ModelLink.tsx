/** The model a node uses, or how to connect one. */

import { Plus } from "lucide-react";
import { getNodeTitle } from "../../i18n";
import type { InspectorCtx } from "./nodeView";

export function ModelLink({ ctx }: { ctx: InspectorCtx }) {
  const { connectedModel, L, modelEdge, renderConnection, nodes, connect, node, locale, addModel } = ctx;
  return (
    <div className="inspector-model-link" data-missing={!connectedModel}>
      <span>{L("Model")}</span>
      {connectedModel && modelEdge ? renderConnection(connectedModel, modelEdge.id, true) : (
        <>
          <strong>{L("Connect a model")}</strong>
          {nodes.some((item) => item.data.kind === "local_model") && (
            <select aria-label={L("Connect an existing model")} value="" onChange={(event) => {
              if (event.target.value) connect({
                source: event.target.value, sourceHandle: "model_ref",
                target: node.id, targetHandle: "model_ref",
              });
            }}>
              <option value="" disabled>{L("Choose an existing model…")}</option>
              {nodes.filter((item) => item.data.kind === "local_model").map((model) => (
                <option key={model.id} value={model.id}>{getNodeTitle(model.data, locale)} · {String(model.data.config.modelPath ?? "").split(/[\\/]/).pop() || L("Unconfigured")}</option>
              ))}
            </select>
          )}
          <button type="button" className="btn-secondary" onClick={addModel}>
            <Plus size={14} /> {L("Add model")}
          </button>
        </>
      )}
    </div>
  );
}
