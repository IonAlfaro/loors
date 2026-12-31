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
  /** What the command written in `content` asks for. */
  expanded?: string;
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
  /** How the work of the turn was checked; on its last message. */
  check?: WorkCheck | null;
}

/** What Loors found out by itself about the work of a turn. */
export interface WorkCheck {
  status: "passed" | "failed" | "not_run";
  commands: string[];
  detail: string;
  /** Tests that existed before the turn and were changed, skipped or deleted. */
  changedTests: string[];
  /** Which attempt it is about, when earlier ones did not pass and were undone. */
  attempt?: number;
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
  /** How many times a request may be tried until its check passes; one when missing. */
  attempts?: number;
  /** The model for subagents and for reviewing commands; none is the conversation's own. */
  helperModel?: string;
  /** The command that checks the work of each turn; none finds it and "off" makes no check. */
  finalCheck?: string;
  /** `false` leaves the files the agent edits without the project's own formatter. */
  formatEdits?: boolean;
  enabledSkills: string[];
  pinnedFiles: string[];
  pinned?: boolean;
  allowedSessionTools: string[];
  messages: AgentChatMessage[];
  executionCheckpoint?: unknown;
  revision?: number;
  /** What going back to an earlier message took out, until the next one is sent. */
  rewound?: { messages: AgentChatMessage[]; files: { path: string }[] };
  updatedAt: number;
}

/** What going back to a message, bringing back what that took out, or forking gives. */
export interface RewindResult {
  session: AgentSession;
  /** The message that was gone back to, to write it again. */
  text: string;
  attachments: string[];
  /** Files left as they are, and why. */
  kept: { path: string; reason: string }[];
  /** How many commands ran after it: what they did stays. */
  commands: number;
}

/** A request that is written once and sent with `/name`. */
export interface AgentCommand {
  name: string;
  description: string;
  /** What can be written after it. */
  hint: string;
  source: "loors" | "project" | "user";
}

/** An agent that works for another one in a copy of the project. */
export interface AgentWorker {
  id: string;
  name: string;
  state: "working" | "finished" | "failed" | "taken";
  /** The tool it is using, and on what; or the error that ended it. */
  tool: string;
  note: string;
  /** The files whose changes are not in the project, once it has ended. */
  files: number | null;
  check: WorkCheck["status"] | null;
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
      /** What "always allow" would allow, as the session keeps it and as it is shown. */
      allowances: string[];
      always: string[];
      /** The worker that wants to do it, when it is not the agent itself. */
      asked_by?: string;
    }
  | {
      type: "worker_updated";
      session_id: string;
      worker: AgentWorker;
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
      check?: WorkCheck;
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

