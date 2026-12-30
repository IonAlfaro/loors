/** What the inspector shows about a node, worked out from the graph. */

import { type CSSProperties } from "react";
import { ArrowDownLeft, ArrowUpRight, Database, GitBranch, Play, PlugZap } from "lucide-react";
import {
  isResourceKind,
  NODE_BLUEPRINTS,
  validateGraphBeforeRun,
  type GraphValidationIssue,
  type LoorsFlowNode,
  type PortSpec,
  type CustomNodeDef,
} from "../../types/graph";
import { useGraphStore } from "../../store/useGraphStore";
import { getNodeLabel } from "../../i18n";

import { NodeIcon } from "../nodes/LoorsNode";
import { getPortLabel, getVisibleNodePorts, PORT_COLORS } from "../nodePorts";

import type { InspectorState } from "./useInspectorState";

export function buildNodeView(state: InspectorState, node: LoorsFlowNode) {
  const { onHighlightEdge, locale, L, nodes, edges, executionResult, updateNodeConfig, attachResourceToNode, setEditingCustomNode, navigation, jumpToNode, followConnection } = state;
  const cfg = node.data.config;
  const blueprint = NODE_BLUEPRINTS[node.data.kind];
  const createsTable = node.data.kind === "create_excel" || node.data.kind === "create_csv";
  const createsDocument = createsTable || node.data.kind === "create_word" || node.data.kind === "create_pdf";
  const readsDocument = node.data.kind === "read_document";
  const typeLabel = getNodeLabel(node.data.kind, locale);
  const nodeTitle = node.data.title === blueprint.label ? typeLabel : node.data.title;
  const requiresModel = node.data.kind === "agent" || node.data.kind === "llm_judge" || node.data.kind === "llm_dispatcher";
  const nodeEdges = edges.filter((edge) => edge.source === node.id || edge.target === node.id);
  const modelEdge = nodeEdges.find((edge) => edge.target === node.id && edge.targetHandle === "model_ref");
  const connectedModel = nodes.find((item) => item.id === modelEdge?.source);
  const nodeIssues = validateGraphBeforeRun(nodes, edges, locale).filter((issue) => issue.nodeId === node.id);
  const fieldWarning = (
    field: NonNullable<GraphValidationIssue["field"]>,
    english: string
  ) => {
    const issue = nodeIssues.find((item) => item.field === field);
    return issue && <small className="inspector-port-warning">{locale === "es" ? issue.message : english}</small>;
  };
  const previousId = navigation?.current === node.id ? navigation.previous[navigation.previous.length - 1] : undefined;
  const previousNode = nodes.find((item) => item.id === previousId);
  const displayTitle = (item: LoorsFlowNode) => item.data.title === NODE_BLUEPRINTS[item.data.kind].label
    ? getNodeLabel(item.data.kind, locale) : item.data.title;
  const renderConnection = (peer: LoorsFlowNode, edgeId: string, incoming: boolean, peerPort?: PortSpec) => (
    <button key={edgeId} type="button" className="inspector-connection"
      onMouseEnter={() => onHighlightEdge(edgeId)}
      onMouseLeave={(event) => { if (!event.currentTarget.matches(":focus-visible")) onHighlightEdge(null); }}
      onFocus={() => onHighlightEdge(edgeId)} onBlur={() => onHighlightEdge(null)}
      onClick={() => followConnection(peer)}>
      <span className="inspector-connection-node" aria-hidden="true"><NodeIcon kind={peer.data.kind} /></span>
      <span className="inspector-connection-text">
        <strong>{displayTitle(peer)}</strong>
        {peerPort && <small>{getPortLabel(peerPort, locale, peer.data.kind)}</small>}
      </span>
      {incoming ? <ArrowDownLeft size={14} aria-hidden="true" /> : <ArrowUpRight size={14} aria-hidden="true" />}
    </button>
  );
  const renderPorts = (title: string, direction: "input" | "output", ports: PortSpec[]) => {
    if (!ports.length) return null;
    const incoming = direction === "input";
    return (
      <section className="inspector-port-group" aria-label={title}>
        <h3>{title}</h3>
        <ul className="inspector-connections">
          {ports.map((port) => {
            const isResource = port.id.endsWith("_ref");
            const isBranch = port.kind === "true" || port.kind === "false" || port.kind === "retry";
            const Icon = isResource ? PlugZap : isBranch ? GitBranch : port.kind === "data" ? Database : Play;
            const connections = nodeEdges.filter((edge) => incoming
              ? edge.target === node.id && (edge.targetHandle ?? blueprint.inputs[0]?.id) === port.id
              : edge.source === node.id && (edge.sourceHandle ?? blueprint.outputs[0]?.id) === port.id);
            const issue = nodeIssues.find((item) => item.port?.direction === direction && item.port.id === port.id);
            return (
              <li key={port.id} className="inspector-port-row"
                style={{ "--inspector-port-color": PORT_COLORS[port.kind] } as CSSProperties}>
                <span className="inspector-port-label">
                  <Icon size={14} aria-hidden="true" />
                  <span>
                    {getPortLabel(port, locale, node.data.kind)}
                    {!incoming && isBranch && executionResult?.out_port === port.id && (
                      <small className="inspector-port-result">{L("Last selected")}</small>
                    )}
                  </span>
                </span>
                <div className="inspector-port-connections">
                  {connections.map((edge) => {
                    const peer = nodes.find((item) => item.id === (incoming ? edge.source : edge.target));
                    if (!peer) return null;
                    const peerPorts = incoming ? getVisibleNodePorts(peer.id, peer.data, edges).outputs : getVisibleNodePorts(peer.id, peer.data, edges).inputs;
                    const peerHandle = incoming ? edge.sourceHandle : edge.targetHandle;
                    const peerPort = peerHandle ? peerPorts.find((item) => item.id === peerHandle) : peerPorts[0];
                    return renderConnection(peer, edge.id, incoming, peerPort);
                  })}
                  {!connections.length && !issue && <small className="inspector-port-empty">{L("Unconnected")}</small>}
                  {issue && <small className="inspector-port-warning">{locale === "es"
                    ? issue.message
                    : node.data.kind === "loop_guard" ? "Connect this port back to close the loop." : "Connect this port to the next step."}</small>}
                </div>
              </li>
            );
          })}
        </ul>
      </section>
    );
  };
  const visiblePorts = getVisibleNodePorts(node.id, node.data, nodeEdges);
  const inputs = visiblePorts.inputs.filter((port) => !(requiresModel && port.id === "model_ref"));
  const resourceInputs = inputs.filter((port) => port.id.endsWith("_ref"));
  const flowInputs = inputs.filter((port) => !resourceInputs.includes(port));
  const configuredResources = resourceInputs.filter((port) => nodeEdges.some(
    (edge) => edge.target === node.id && edge.targetHandle === port.id,
  ));
  const availableResources = resourceInputs.filter((port) => !configuredResources.includes(port));
  const consumers = visiblePorts.outputs.filter((port) => isResourceKind(node.data.kind) && port.id.endsWith("_ref"));
  const outputs = visiblePorts.outputs.filter((port) => !consumers.includes(port));
  const hasBranches = outputs.length > 1 && !outputs.some((port) => port.kind === "exec");
  const branches = hasBranches && renderPorts(L("Branches"), "output", outputs);
  const valuePort = visiblePorts.outputs.find((port) => port.id === executionResult?.value_port);
  const selectedPort = visiblePorts.outputs.find((port) => port.id === executionResult?.out_port);
  const addModel = () => {
    attachResourceToNode(node.id, "local_model");
    const state = useGraphStore.getState();
    const model = state.nodes.find((item) => item.id === state.selectedNodeId);
    if (model) jumpToNode(model);
  };

  const canConvertCustom =
    node.data.kind === "shell" || node.data.kind === "http_request";

  const handleConvertToCustom = () => {
    const def: CustomNodeDef =
      node.data.kind === "shell"
        ? {
            id: "",
            label: `${node.data.title} Custom`,
            category: "Custom",
            accent: "#f472b6",
            description: "Script reutilizable convertido desde Shell",
            runner: "shell",
            commandTemplate: String(cfg.command ?? "echo {{args}}"),
            promptTemplate: "",
            httpMethod: "POST",
            httpUrl: "",
            httpHeaders: "{}",
            httpBody: "{}",
            branchOnExit: true,
            fields: [
              {
                key: "args",
                label: "Argumentos",
                fieldType: "text",
                defaultValue: "",
              },
            ],
          }
        : {
            id: "",
            label: `${node.data.title} Custom`,
            category: "Custom",
            accent: "#38bdf8",
            description: "Llamada HTTP reutilizable convertida desde HTTP Request",
            runner: "http",
            commandTemplate: "",
            promptTemplate: "",
            httpMethod: String(cfg.method ?? "POST"),
            httpUrl: String(cfg.url ?? ""),
            httpHeaders: String(cfg.headersJson ?? "{}"),
            httpBody: String(cfg.bodyTemplate ?? "{}"),
            branchOnExit: false,
            fields: [],
          };
    setEditingCustomNode(def);
  };

  const toggleTool = (tool: string) => {
    const current = Array.isArray(cfg.tools) ? (cfg.tools as string[]) : [];
    const next = current.includes(tool)
      ? current.filter((t) => t !== tool)
      : [...current, tool];
    updateNodeConfig(node.id, { tools: next });
  };

  return { cfg, blueprint, createsTable, createsDocument, readsDocument, typeLabel, nodeTitle, requiresModel, nodeEdges, modelEdge, connectedModel, nodeIssues, fieldWarning, previousId, previousNode, displayTitle, renderConnection, renderPorts, visiblePorts, inputs, resourceInputs, flowInputs, configuredResources, availableResources, consumers, outputs, hasBranches, branches, valuePort, selectedPort, addModel, canConvertCustom, handleConvertToCustom, toggleTool };
}

export type NodeView = ReturnType<typeof buildNodeView>;
export type InspectorCtx = Omit<InspectorState, "node"> & NodeView & { node: LoorsFlowNode };
