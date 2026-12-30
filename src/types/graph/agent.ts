/** Types of Agent Mode, as the backend sends them. */

import type { PermissionMode, ReasoningEffort } from "./models.ts";

export interface AgentToolCallRecord {
  id: string;
  name: string;
  argsJson: string;
  status: string;
  outputPreview: string;
  durationMs: number;
  exitCode?: number | null;
  filePath?: string | null;
  previousContent?: string | null;
  fileExisted?: boolean;
  diffPreview?: string | null;
  addedLines: number;
  removedLines: number;
  screenshotPath?: string | null;
  cursorX?: number | null;
  cursorY?: number | null;
  undone: boolean;
}

export interface AgentChatMessage {
  id: string;
  role: "user" | "assistant";
  content: string;
  thinking: string;
  attachments?: string[];
  toolCalls: AgentToolCallRecord[];
  timestamp: number;
  inferenceMs?: number | null;
  firstTokenMs?: number | null;
  /** How long it spent on `thinking`. */
  thinkingMs?: number | null;
  tokensPerSecond?: number | null;
  prefillMs?: number | null;
  generationMs?: number | null;
  promptTokens?: number | null;
  contextCapacity?: number | null;
}

export interface AgentLimits {
  iterations?: number;
  totalInferences?: number;
  identicalResults?: number;
  recoveryAttempts?: number;
}

export interface AgentSession {
  id: string;
  title: string;
  workspace: string;
  modelPath: string;
  permissionMode: PermissionMode;
  useRag: boolean;
  compactAtTokens?: number;
  agentLimits?: AgentLimits;
  reasoningEffort?: ReasoningEffort;
  enabledSkills: string[];
  pinnedFiles: string[];
  pinned?: boolean;
  allowedSessionTools: string[];
  messages: AgentChatMessage[];
  executionCheckpoint?: unknown;
  revision?: number;
  updatedAt: number;
}

export interface AgentSessionSummary {
  id: string;
  title: string;
  workspace: string;
  updatedAt: number;
  messageCount: number;
  recoveryAvailable?: boolean;
  permissionMode: PermissionMode;
  pinned?: boolean;
}

export interface AgentTodoItem {
  title: string;
  status: "pending" | "in_progress" | "done" | "failed" | string;
}

export interface SavedMcpServer {
  id: string;
  name: string;
  enabled: boolean;
  command: string;
  args: string[];
  env: Record<string, string>;
  allowedTools: string[];
}

export interface AgentArtifactPreview {
  title: string;
  path: string;
  kind: "markdown" | "html" | string;
  content: string;
}

export interface PendingAgentQuestion {
  callId: string;
  requestId: string;
  question: string;
  options: string[];
  allowMultiple: boolean;
}

export type AgentChatEvent = { turn_id?: string | null; seq?: number } & (
  | {
      type: "token";
      session_id: string;
      message_id: string;
      is_thinking: boolean;
      token: string;
    }
  | {
      type: "harness_progress";
      session_id: string;
      task_title?: string | null;
      phase: string;
      inferences: number;
      inference_limit: number;
    }
  | {
      type: "prompt_progress";
      session_id: string;
      processed: number;
      total: number;
      cache: number;
    }
  | {
      type: "todo_updated";
      session_id: string;
      items: AgentTodoItem[];
    }
  | {
      type: "question_requested";
      session_id: string;
      call_id: string;
      request_id: string;
      question: string;
      options: string[];
      allow_multiple: boolean;
    }
  | {
      type: "artifact_updated";
      session_id: string;
      title: string;
      path: string;
      kind: string;
      content: string;
    }
  | {
      type: "tool_started";
      session_id: string;
      message_id: string;
      call: AgentToolCallRecord;
    }
  | {
      type: "tool_output";
      session_id: string;
      call_id: string;
      tail: string;
    }
  | {
      type: "tool_finished";
      session_id: string;
      message_id: string;
      call: AgentToolCallRecord;
    }
  | {
      type: "permission_requested";
      request_id: string;
      session_id: string;
      message_id: string;
      call_id: string;
      tool_name: string;
      summary: string;
      preview: string;
    }
  | {
      type: "context_usage";
      session_id: string;
      model_path: string;
      used_tokens: number;
      max_tokens: number;
      compact_at_tokens: number;
    }
  | {
      /** A message the user sent during the turn reached the model. */
      type: "user_message_injected";
      session_id: string;
      message: AgentChatMessage;
    }
  | {
      type: "turn_finished";
      session_id: string;
      status: string;
      context_used_chars: number;
      context_max_tokens: number;
      summary: string;
    });

export interface BrowserFrameEvent {
  session_id: string;
  url: string;
  title: string;
  action: string;
  target_label: string | null;
  cursor_x: number | null;
  cursor_y: number | null;
  frame_base64: string;
  console_errors: string[];
  network_errors: string[];
}

