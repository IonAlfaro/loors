/** Named inputs and outputs exposed by the workflow to the interface. */

import { Plus, Trash2 } from "lucide-react";
import type { Translate } from "../../translations/translate";
import type { LoorsFlowNode } from "../../types/graph";
import type { MiniAppDesign, MiniAppInput, MiniAppOutput } from "./model";

interface PortEditorProps {
  design: MiniAppDesign;
  entries: LoorsFlowNode[];
  exits: LoorsFlowNode[];
  addPort: (node: LoorsFlowNode | undefined) => void;
  setInputs: (inputs: MiniAppInput[]) => void;
  setOutputs: (outputs: MiniAppOutput[]) => void;
  L: Translate;
}

function NodeOptions({ nodes, L, disabled }: {
  nodes: LoorsFlowNode[];
  L: Translate;
  disabled?: (nodeId: string) => boolean;
}) {
  return <>
    <option value="">{L("Choose a node")}</option>
    {nodes.map(({ id, data }) => <option value={id} key={id} disabled={disabled?.(id)}>{data.title}</option>)}
  </>;
}

export function InterfacePorts({ design, entries, exits, addPort, setInputs, setOutputs, L }: PortEditorProps) {
  const availableExit = exits.find(({ id }) => !design.outputs.some(({ nodeId }) => nodeId === id));
  const availableEntry = entries.find(({ id }) => !design.inputs.some(({ nodeId }) => nodeId === id));
  return <>
    <section className="miniapp-editor-section">
      <header><h3>{L("Workflow inputs")}</h3>
        <button type="button" className="btn-secondary" disabled={!availableEntry || design.inputs.length >= 12}
          onClick={() => addPort(availableEntry)}>
          <Plus size={14} />{L("Add input")}
        </button>
      </header>
      {design.inputs.map((input) => {
        const update = (patch: Partial<MiniAppInput>) => setInputs(design.inputs.map((row) => row.id === input.id ? { ...row, ...patch } : row));
        return <div className="miniapp-port" key={input.id}>
          <label className="field"><span>{L("Label")}</span><input value={input.label} maxLength={120} onChange={(event) => update({ label: event.target.value })} /></label>
          <label className="field"><span>{L("Entry node")}</span>
            <select value={input.nodeId} onChange={(event) => update({ nodeId: event.target.value })}>
              <NodeOptions nodes={entries} L={L} />
            </select>
          </label>
          <button type="button" className="icon-btn" aria-label={L("Remove input")} onClick={() => setInputs(design.inputs.filter((row) => row.id !== input.id))}><Trash2 size={15} /></button>
        </div>;
      })}
    </section>
    <section className="miniapp-editor-section">
      <header><h3>{L("Workflow outputs")}</h3>
        <button type="button" className="btn-secondary" disabled={design.outputs.length >= 12 || !availableExit}
          onClick={() => addPort(availableExit)}>
          <Plus size={14} />{L("Add output")}
        </button>
      </header>
      {design.outputs.map((output) => {
        const update = (patch: Partial<MiniAppOutput>) => setOutputs(design.outputs.map((row) => row.id === output.id ? { ...row, ...patch } : row));
        return <div className="miniapp-port" key={output.id}>
          <label className="field"><span>{L("Label")}</span><input value={output.label} maxLength={120} onChange={(event) => update({ label: event.target.value })} /></label>
          <label className="field"><span>{L("Output node")}</span>
            <select value={output.nodeId} onChange={(event) => update({ nodeId: event.target.value })}>
              <NodeOptions nodes={exits} L={L} disabled={(id) => design.outputs.some((row) => row.id !== output.id && row.nodeId === id)} />
            </select>
          </label>
          <label className="field"><span>{L("Format")}</span>
            <select value={output.format} onChange={(event) => update({ format: event.target.value === "json" ? "json" : "text" })}>
              <option value="text">{L("Text")}</option><option value="json">{L("JSON")}</option>
            </select>
          </label>
          <label className="field"><span>{L("Value template")}</span><input value={output.template} maxLength={16000} onChange={(event) => update({ template: event.target.value })} /></label>
          <button type="button" className="icon-btn" aria-label={L("Remove output")} onClick={() => setOutputs(design.outputs.filter((row) => row.id !== output.id))}><Trash2 size={15} /></button>
        </div>;
      })}
    </section>
  </>;
}
