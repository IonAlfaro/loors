/** The events of a workflow run, as the backend sends them. */



export type NodeRunStatus = "idle" | "running" | "success" | "error" | "paused";

export type LogStreamKind = "system" | "stdout" | "stderr" | "agent" | "thinking";

export type RunStatus =
  | "idle"
  | "running"
  | "completed"
  | "exhausted"
  | "failed"
  | "cancelled";

export interface NodeExecutionResult {
  type: "node_result";
  run_id: string;
  node_id: string;
  status: NodeRunStatus;
  iteration: number;
  step: number;
  out_port: string | null;
  value_port: string | null;
  value_preview: string | null;
  value_truncated: boolean;
  /** Measured by the Studio from the node's "running" event; not sent by the engine. */
  durationMs?: number;
}

export type EngineEvent =
  | NodeExecutionResult
  | {
      type: "run_started";
      run_id: string;
      workflow_name: string;
    }
  | {
      /** Continues an interrupted run, which keeps its id; it comes instead of `run_started`. */
      type: "run_resumed";
      run_id: string;
      workflow_name: string;
      from_node: string | null;
      step: number;
    }
  | {
      type: "node_status";
      run_id: string;
      node_id: string;
      status: NodeRunStatus;
      iteration: number;
      message: string | null;
    }
  | {
      type: "node_log";
      run_id: string;
      node_id: string;
      node_title: string;
      iteration: number;
      stream: LogStreamKind;
      text: string;
    }
  | {
      type: "iteration_changed";
      run_id: string;
      iteration: number;
      max_iterations: number;
    }
  | {
      type: "model_state";
      loaded: boolean;
      model_name: string | null;
      context_size: number | null;
      /** A cloud/API model: nothing is in memory, and a local model may still be loaded. */
      cloud?: boolean;
    }
  | {
      type: "human_gate_waiting";
      request_id: string;
      run_id: string;
      node_id: string;
      node_title: string;
      iteration: number;
      message: string;
      git_diff: string;
      form_schema?: Record<string, unknown> | null;
      form_initial?: Record<string, unknown> | null;
      four_eyes?: boolean;
    }
  | {
      type: "human_gate_sla";
      request_id: string;
      run_id: string;
      node_id: string;
      node_title: string;
      stage: "reminder" | "escalated";
      message: string;
    }
  /** The gate got its answer, through any channel, or stopped waiting. */
  | { type: "human_gate_resolved"; request_id: string; run_id: string }
  | {
      type: "swarm_agent_status";
      run_id: string;
      node_id: string;
      agent_id: string;
      agent_name: string;
      role: string;
      status: string;
      summary: string;
    }
  | {
      type: "swarm_board_message";
      run_id: string;
      node_id: string;
      seq: number;
      from: string;
      mentions: string[];
      content: string;
      timestamp: string;
    }
  | {
      type: "run_finished";
      run_id: string;
      outcome: "completed" | "exhausted" | "failed" | "cancelled";
      total_iterations: number;
      summary: string;
    };

export interface HumanGatePrompt {
  requestId: string;
  runId: string;
  nodeId: string;
  nodeTitle: string;
  iteration: number;
  message: string;
  gitDiff: string;
  /** JSON Schema of the form the reviewer must fill in to approve. */
  formSchema?: Record<string, unknown> | null;
  formInitial?: Record<string, unknown> | null;
  fourEyes?: boolean;
  /** Set once the gate has waited past its service level. */
  slaStage?: "reminder" | "escalated" | null;
}

export interface SwarmWorkerSpec {
  id: string;
  name: string;
  role: string;
  systemPrompt: string;
  modelPath: string;
  tools: string[];
  maxSteps: number;
  useWorktree?: boolean;
}

export interface SwarmAgentLiveStatus {
  nodeId: string;
  agentId: string;
  agentName: string;
  role: string;
  status: string;
  summary: string;
}

export interface SwarmBoardLiveMessage {
  id: string;
  nodeId: string;
  seq: number;
  from: string;
  mentions: string[];
  content: string;
  timestamp: string;
}
