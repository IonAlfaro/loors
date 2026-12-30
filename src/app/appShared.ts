/** The heavy panels, loaded the first time they open. */

import { lazy } from "react";
import { type EdgeTypes, type NodeTypes } from "@xyflow/react";
import { LoopbackEdge } from "../components/nodes/LoopbackEdge";
import { LoorsNode } from "../components/nodes/LoorsNode";

export const Inspector = lazy(() => import("../components/Inspector").then((module) => ({ default: module.Inspector })));
export const OperatorInbox = lazy(() => import("../components/OperatorInbox").then((module) => ({ default: module.OperatorInbox })));
export const WorkflowIoModal = lazy(() => import("../components/WorkflowIoModal").then((module) => ({ default: module.WorkflowIoModal })));
export const SettingsModal = lazy(() => import("../components/SettingsModal").then((module) => ({ default: module.SettingsModal })));
export const ModelTuningModal = lazy(() => import("../components/ModelTuningModal").then((module) => ({ default: module.ModelTuningModal })));
export const ArchitectChat = lazy(() => import("../components/ArchitectChat").then((module) => ({ default: module.ArchitectChat })));
export const AgentWorkspaceView = lazy(() => import("../components/AgentWorkspaceView").then((module) => ({ default: module.AgentWorkspaceView })));

export const edgeTypes: EdgeTypes = { loopback: LoopbackEdge };

export const nodeTypes: NodeTypes = {
  loorsNode: LoorsNode,
  loopyNode: LoorsNode,
};
