/** How each node kind looks and starts: label, icon, colour and default settings. */

import workflowContract from "../workflow-contract.json" with { type: "json" };
import type { LoorsNodeKind, PortSpec } from "../graph";
import { DEFAULT_DISPATCHER_ROUTES } from "./dispatcher.ts";

export interface NodeBlueprint {
  kind: LoorsNodeKind;
  label: string;
  accent: string;
  description: string;
  inputs: PortSpec[];
  outputs: PortSpec[];
  defaultConfig: Record<string, unknown>;
}

export const NODE_BLUEPRINTS: Record<LoorsNodeKind, NodeBlueprint> = {
  task_input: {
    kind: "task_input",
    label: "Task Input",
    accent: "var(--node-receive)",
    description: "Defines the initial task prompt and project workspace.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "prompt", label: "prompt", kind: "data" },
    ],
    defaultConfig: {
      workspace: ".",
      prompt: "Fix the failing tests and verify everything builds cleanly.",
    },
  },
  trigger: {
    kind: "trigger",
    label: "Trigger",
    accent: "var(--node-receive)",
    description: "Starts the workflow from a Webhook, Cron, interval, Telegram, Slack or incoming e-mail.",
    inputs: [],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "payload", label: "payload", kind: "data" },
    ],
    defaultConfig: {
      triggerType: "webhook",
      webhookPort: 14290,
      webhookToken: "",
      intervalMinutes: 30,
      cronExpr: "0 * * * *",
      botToken: "",
      allowedChatId: "",
      emailMode: "webhook",
      emailWebhookPort: 14291,
      emailAuthToken: "",
      emailPollUrl: "",
      emailPollToken: "",
      emailPollSeconds: 60,
      emailAllowedSenders: "",
      concurrencyPolicy: "",
      maxConcurrent: 2,
      runOnStart: false,
      payloadTemplate: "Event received by the Trigger.",
    },
  },
  workspace: {
    kind: "workspace",
    label: "Workspace / Project",
    accent: "var(--node-technical)",
    description: "Pluggable project folder: connect to Agent/Shell/RAG or run inline to switch workspace.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
    ],
    defaultConfig: {
      path: "",
      inlineExec: false,
    },
  },
  local_model: {
    kind: "local_model",
    label: "Model",
    accent: "var(--node-model)",
    description: "Selects the local GGUF model (llama.cpp) or Cloud API for connected agents and judges.",
    inputs: [],
    outputs: [{ id: "model_ref", label: "model", kind: "model" }],
    defaultConfig: {
      modelPath: "models/qwen2.5-coder-7b-instruct-q4_k_m.gguf",
      mmprojPath: "",
      contextSize: 0,
      gpuLayers: -1,
      temperature: 0.2,
      topP: 0.95,
      maxTokens: 0,
      flashAttn: true,
    },
  },
  skill: {
    kind: "skill",
    label: "Skill (SKILL.md)",
    accent: "var(--node-skill)",
    description: "Loads a Markdown Skill (.md) to inject specialized instructions into an Agent.",
    inputs: [],
    outputs: [{ id: "skill_ref", label: "skill", kind: "skill" }],
    defaultConfig: {
      mode: "inject",
      skillPath: "",
      description: "Specialized rules and instructions for the agent",
      inlineInstructions: "",
    },
  },
  mcp_server: {
    kind: "mcp_server",
    label: "MCP Server",
    accent: "var(--node-mcp)",
    description: "Connects an external MCP server (stdio) to expose extra tools to the Agent.",
    inputs: [],
    outputs: [{ id: "mcp_ref", label: "mcp", kind: "mcp" }],
    defaultConfig: {
      serverName: "filesystem",
      command: "npx",
      args: "-y @modelcontextprotocol/server-filesystem .",
      envJson: "{}",
      allowedTools: "",
    },
  },
  agent: {
    kind: "agent",
    label: "Agent Node",
    accent: "var(--node-decide)",
    description: "Autonomous AI agent with file, shell, git, RAG, web search, and browser tools.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "model_ref", label: "model", kind: "model" },
      { id: "skill_ref", label: "skills", kind: "skill" },
      { id: "mcp_ref", label: "mcp", kind: "mcp" },
      { id: "knowledge_ref", label: "knowledge", kind: "data" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
      { id: "feedback", label: "retry", kind: "retry" },
    ],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "response", label: "output", kind: "data" },
    ],
    defaultConfig: {
      systemPrompt:
        "You are an expert software engineer. Use your tools to explore, read, make surgical edits, and verify changes.",
      tools: [
        "list_files",
        "find_files",
        "grep_search",
        "read_file",
        "compare_documents",
        "edit_file",
        "write_file",
        "create_excel",
        "create_csv",
        "create_word",
        "create_pdf",
        "run_cmd",
        "git_diff",
      ],
      maxSteps: 0,
    },
  },
  shell: {
    kind: "shell",
    label: "Run Command",
    accent: "var(--node-technical)",
    description: "Runs a shell command, build, or test suite and branches on exit code.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
    ],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "stderr", label: "stderr", kind: "data" },
    ],
    defaultConfig: {
      command: "cargo test",
      timeoutSec: 120,
    },
  },
  condition: {
    kind: "condition",
    label: "Condition",
    accent: "var(--node-decide)",
    description: "Branches execution based on exit code, output text match, or iteration count.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "true", label: "true", kind: "true" },
      { id: "false", label: "false", kind: "false" },
    ],
    defaultConfig: {
      expression: "exit_code == 0",
    },
  },
  loop_guard: {
    kind: "loop_guard",
    label: "Loop Guard",
    accent: "var(--node-technical)",
    description: "Controls maximum loop iterations and injects feedback back into the agent.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "feedback", label: "error", kind: "data" },
    ],
    outputs: [
      { id: "retry", label: "retry", kind: "retry" },
      { id: "exhausted", label: "max_hit", kind: "false" },
      { id: "stalled", label: "stalled", kind: "false" },
    ],
    defaultConfig: {
      maxIterations: 5,
      stagnationWindow: 0,
      minImprovement: 0,
      feedbackTemplate: "The tests failed. Fix the code using this error:\n{{stderr}}",
    },
  },
  git_checkpoint: {
    kind: "git_checkpoint",
    label: "Git Snapshot",
    accent: "var(--node-technical)",
    description: "Creates a Git snapshot before edits or reverts changes on failure.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      mode: "diff",
    },
  },
  knowledge_rag: {
    kind: "knowledge_rag",
    label: "Knowledge Search",
    accent: "var(--node-read)",
    description: "Indexes code, PDFs (with pages/OCR), and Office docs for hybrid BM25 + semantic vector search.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
    ],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "knowledge_ref", label: "knowledge", kind: "data" },
    ],
    defaultConfig: {
      mode: "hybrid",
      subpath: "",
      queryTemplate: "{{current_prompt}}",
      topK: 5,
      maxChars: 6000,
      embeddingModel: "",
      workspace: "",
      inlineExec: false,
    },
  },
  context_compactor: {
    kind: "context_compactor",
    label: "Context Compactor",
    accent: "var(--node-technical)",
    description: "Compresses long conversation history and logs to stay within context budget.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      maxChars: 4000,
      template:
        "Goal: {{prompt}}\nIteration: {{iteration}}\nLast error:\n{{stderr}}\nCurrent diff:\n{{git_diff}}",
    },
  },
  human_gate: {
    kind: "human_gate",
    label: "Human Gate",
    accent: "var(--node-approve)",
    description: "Pauses the workflow so you can review the content or Git diff and approve or send feedback.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "approved", label: "approved", kind: "true" },
      { id: "rejected", label: "feedback", kind: "retry" },
    ],
    defaultConfig: {
      message: "Review the generated diff. Approve the changes or ask for adjustments?",
    },
  },
  memory_file: {
    kind: "memory_file",
    label: "State File",
    accent: "var(--node-technical)",
    description: "Reads, appends, or overwrites a persistent Markdown/JSON state file across loop iterations.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      mode: "read",
      filePath: ".loors/BACKLOG.md",
      template:
        "## Iteration {{iteration}}\n- Result: {{agent_output}}\n- Evaluation: {{judge_reason}}\n",
    },
  },
  llm_judge: {
    kind: "llm_judge",
    label: "LLM Judge",
    accent: "var(--node-decide)",
    description: "Evaluates output quality with an AI rubric and routes to pass or fail.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "model_ref", label: "model", kind: "model" },
    ],
    outputs: [
      { id: "pass", label: "pass", kind: "true" },
      { id: "fail", label: "fail", kind: "false" },
    ],
    defaultConfig: {
      rubric:
        "Check that the changes meet the goal, pass the tests and improve the project without regressions.",
      inputTemplate:
        "Goal: {{prompt}}\nExit code: {{exit_code}}\nStderr:\n{{stderr}}\nDiff:\n{{git_diff}}\nMemory:\n{{memory}}",
    },
  },
  llm_dispatcher: {
    kind: "llm_dispatcher",
    label: "LLM Router",
    accent: "var(--node-decide)",
    description: "Classifies input with AI and dynamically routes execution across multiple output ports.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "model_ref", label: "model", kind: "model" },
    ],
    outputs: [{ id: "fallback", label: "Fallback", kind: "false" }],
    defaultConfig: {
      instructions:
        "Read the input and choose exactly one route, from the description of each department or category.",
      inputTemplate: "{{current_prompt}}",
      reasoningEffort: "low",
      routes: DEFAULT_DISPATCHER_ROUTES,
    },
  },
  email: {
    kind: "email",
    label: "Email (IMAP / SMTP / Draft)",
    accent: "var(--node-send)",
    description: "Reads emails and attachments via IMAP, sends emails via SMTP, or saves drafts to IMAP Drafts / .eml.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
    ],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      action: "send",
      imapHost: "",
      imapPort: 993,
      imapTls: true,
      imapUser: "",
      imapPassword: "",
      mailbox: "INBOX",
      searchQuery: "UNSEEN",
      maxMessages: 10,
      markSeen: false,
      smtpHost: "",
      smtpPort: 587,
      smtpTlsMode: "starttls",
      smtpUser: "",
      smtpPassword: "",
      from: "",
      to: "",
      cc: "",
      subject: "",
      bodyTemplate: "{{agent_output}}",
      html: false,
      inReplyTo: "",
      attachmentsTemplate: "",
      draftsMailbox: "Drafts",
      emlPath: ".loors/drafts/draft-{{run_id}}.eml",
    },
  },
  http_request: {
    kind: "http_request",
    label: "HTTP Request",
    accent: "var(--node-technical)",
    description: "Calls external REST/JSON APIs (Jira, GitHub, Slack, webhooks) with template variables.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      method: "GET",
      url: "https://your-company.atlassian.net/rest/api/3/issue/PROJ-123",
      headersJson: "{\n  \"Authorization\": \"Basic ${JIRA_AUTH_B64}\",\n  \"Accept\": \"application/json\"\n}",
      bodyTemplate: "",
    },
  },
  database: {
    kind: "database",
    label: "Database (SQL)",
    accent: "var(--node-technical)",
    description: "Queries or writes SQLite, PostgreSQL, MySQL, SQL Server or Oracle with bound parameters; result in {{db_result}}.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      engine: "sqlite",
      path: ".loors/db/loors.sqlite",
      connectionUrl: "",
      mode: "read",
      createIfMissing: false,
      schemaSql: "",
      query: "SELECT * FROM tabla WHERE columna = ?",
      paramsTemplate: "[\"{{agent_output}}\"]",
      maxRows: 200,
      timeoutSeconds: 30,
    },
  },
  parallel_fanout: {
    kind: "parallel_fanout",
    label: "Parallel Branches",
    accent: "var(--node-technical)",
    description: "Spawns isolated Git worktrees to run parallel branches concurrently.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "branch_a", label: "branch_a", kind: "data" },
      { id: "branch_b", label: "branch_b", kind: "data" },
      { id: "merged", label: "merged", kind: "true" },
    ],
    defaultConfig: {
      useWorktrees: true,
    },
  },
  swarm: {
    kind: "swarm",
    label: "Agent Team",
    accent: "var(--node-technical)",
    description: "Synchronized multi-agent team with shared @mention message board, safe GPU/cloud concurrency, and optional Git worktrees.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "model_ref", label: "model", kind: "model" },
      { id: "skill_ref", label: "skill", kind: "skill" },
      { id: "mcp_ref", label: "mcp", kind: "mcp" },
      { id: "knowledge_ref", label: "rag", kind: "data" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
      { id: "feedback", label: "feedback", kind: "retry" },
    ],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      planningMode: "auto",
      objectiveTemplate: "{{current_prompt}}",
      coordinatorPrompt:
        "Analyze the objective and hardware budget, decide how many specialist workers or batch subtasks are needed, spawn them with swarm_spawn_worker or swarm_spawn_batch, review their deliverables, and call swarm_finish with a complete synthesized report.",
      maxRounds: 8,
      maxConcurrency: 0,
      useWorktrees: false,
      workers: [],
    },
  },
  subgraph: {
    kind: "subgraph",
    label: "Sub-workflow",
    accent: "var(--node-technical)",
    description: "Runs another saved .loors.json workflow as a reusable step.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      workflowPath: "",
      inputTemplate: "{{current_prompt}}",
    },
  },
  custom: {
    kind: "custom",
    label: "Custom Node",
    accent: "var(--node-send)",
    description: "User-defined reusable node: Shell, HTTP or Prompt.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "model_ref", label: "model", kind: "model" },
    ],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      runner: "shell",
      commandTemplate: "echo Hola desde mi nodo custom",
      branchOnExit: true,
      accent: "#f472b6",
      customFields: [],
    },
  },
  notify: {
    kind: "notify",
    label: "Notify",
    accent: "var(--node-send)",
    description: "Sends notifications or reports to Teams, Telegram, Slack, Discord, e-mail or any webhook.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      channel: "telegram",
      botToken: "",
      chatId: "",
      webhookUrl: "",
      messageTemplate: "{{agent_output}}",
    },
  },
  for_each: {
    kind: "for_each",
    label: "For Each / Iterator",
    accent: "var(--node-technical)",
    description: "Iterates over a JSON array or lines, emitting {{item}} to 'each' and finishing via 'done'.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "each", label: "each", kind: "retry" },
      { id: "done", label: "done", kind: "true" },
    ],
    defaultConfig: {
      itemsSource: "{{agent_output}}",
      splitMode: "auto",
      maxItems: 0,
    },
  },
  create_excel: {
    kind: "create_excel",
    label: "Create Excel",
    accent: "var(--node-send)",
    description: "Writes JSON objects to a styled .xlsx workbook (frozen header, filters, real dates, several sheets).",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "data.xlsx", sourceTemplate: "{{agent_output}}", columnKeys: "" },
  },
  excel_rows: {
    kind: "excel_rows",
    label: "Excel Rows",
    accent: "var(--node-send)",
    description: "Adds rows to an .xlsx that already exists, or updates them by a key column, keeping its format.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "log.xlsx", sourceTemplate: "{{agent_output}}", sheet: "", keyColumn: "" },
  },
  cloud_file: {
    kind: "cloud_file",
    label: "Cloud File",
    accent: "var(--node-send)",
    description: "Brings a file from OneDrive, SharePoint or Google Drive into the workspace, or uploads one to a folder there.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { connection: "", operation: "download", path: "", localPath: "", fileName: "" },
  },
  create_csv: {
    kind: "create_csv",
    label: "Create CSV",
    accent: "var(--node-send)",
    description: "Writes an array of JSON objects to a CSV file, separated by commas or semicolons.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "data.csv", sourceTemplate: "{{agent_output}}", columnKeys: "", separator: "," },
  },
  create_word: {
    kind: "create_word",
    label: "Create Word",
    accent: "var(--node-send)",
    description: "Creates an editable .docx from Markdown (or title and sections) with real styles, lists, tables, and page numbers.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "report.docx", sourceTemplate: "{{agent_output}}" },
  },
  create_pdf: {
    kind: "create_pdf",
    label: "Create PDF",
    accent: "var(--node-send)",
    description: "Creates a PDF from Markdown (or title and sections), with headings, lists, tables, and code.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "report.pdf", sourceTemplate: "{{agent_output}}" },
  },
  read_document: {
    kind: "read_document",
    label: "Read Document",
    accent: "var(--node-read)",
    description: "Extracts text and tables from .pdf (with pages & automatic OCR), .docx/.doc, .odt, .xlsx/.xls, .pptx/.ppt, .epub, .csv, and images.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "", startPage: 0, endPage: 0 },
  },
  compare_documents: {
    kind: "compare_documents",
    label: "Compare Documents",
    accent: "var(--node-read)",
    description: "Compares two documents (.pdf, .docx, .odt, .xlsx, .txt) and outputs a structured redline diff with page/section headers.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "workspace_ref", label: "workspace", kind: "data" },
    ],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { pathA: "", pathB: "", contextLines: 3 },
  },
  data_transform: {
    kind: "data_transform",
    label: "Transform Data",
    accent: "var(--node-read)",
    description: "Extracts a JSON value and selects or renames fields in an object or each element of an array.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      sourceTemplate: "{{agent_output}}",
      rootPointer: "",
      fields: [],
    },
  },
  json_validator: {
    kind: "json_validator",
    label: "JSON Validator",
    accent: "var(--node-read)",
    description: "Extracts and validates strict JSON and required keys, routing to 'valid' or 'invalid'.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "valid", label: "valid", kind: "true" },
      { id: "invalid", label: "invalid", kind: "false" },
    ],
    defaultConfig: {
      sourceTemplate: "{{agent_output}}",
      expectType: "object",
      requiredKeys: "",
    },
  },
  verifier: {
    kind: "verifier",
    label: "Verifier",
    accent: "var(--node-technical)",
    description: "Checks the agent's work independently (command, repeated run or citations) and detects tampering and rule violations; routes to 'pass', 'fail' or 'violation'.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "pass", label: "pass", kind: "true" },
      { id: "fail", label: "fail", kind: "false" },
      { id: "violation", label: "violation", kind: "false" },
    ],
    defaultConfig: {
      runner: "command",
      phase: "check",
      command: "",
      protectedPaths: "",
      forbiddenPatterns: "",
    },
  },
  research_state: {
    kind: "research_state",
    label: "Research Notebook",
    accent: "var(--node-technical)",
    description: "Writes to or reads from the run's shared research notebook: claims, evidence, dead ends and questions.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      op: "record",
      kind: "claim",
      key: "",
      text: "{{agent_output}}",
    },
  },
  knowledge_ingest: {
    kind: "knowledge_ingest",
    label: "Knowledge Ingest",
    accent: "var(--node-technical)",
    description: "Saves web pages (or project files) as text with their origin, notes them as sources in the research notebook and refreshes the knowledge index.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      sources: "",
      folder: ".loors/sources",
      index: true,
      allowPrivateNetwork: false,
    },
  },
  kernel: {
    kind: "kernel",
    label: "Python Kernel",
    accent: "var(--node-technical)",
    description: "Runs Python in a session that keeps its variables between steps, for long calculations and data work. In Docker with no network, in a virtual environment Loors creates, in one of yours, or on this machine.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      session: "default",
      code: "",
      environment: "docker",
      dockerImage: "python:3.12-slim",
      allowHost: false,
      network: false,
      interpreter: "",
      venvName: "",
      packages: "",
      snapshot: false,
      timeoutSec: 120,
      reset: false,
    },
  },
  parallel_map: {
    kind: "parallel_map",
    label: "Parallel Map",
    accent: "var(--node-technical)",
    description: "Runs N attempts of the connected steps in parallel, each with its own variant and budget, and collects the results for a Select Result node.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "each", label: "each", kind: "retry" },
      { id: "merged", label: "merged", kind: "true" },
    ],
    defaultConfig: {
      count: 3,
      variants: "",
      maxConcurrency: 2,
      useWorktrees: false,
      branchMaxLlmCalls: 0,
      branchMaxSeconds: 0,
      resultTemplate: "{{agent_output}}",
    },
  },
  select: {
    kind: "select",
    label: "Select Result",
    accent: "var(--node-technical)",
    description: "Chooses among the attempts of a Parallel Map: best score, first to pass, or merged. Never picks an attempt that broke a rule.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "none", label: "none", kind: "false" },
    ],
    defaultConfig: {
      strategy: "best_score",
      requirePass: true,
      dedupe: true,
    },
  },
  output: {
    kind: "output",
    label: "Output",
    accent: "var(--node-send)",
    description: "Marks the final completion state and summarizes the workflow run.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [],
    defaultConfig: {
      label: "Completed",
    },
  },
};

// Keep editor handles sourced from the same versioned catalog the import path
// and Rust executor validate. Labels and visual kinds stay local to Studio.
for (const kind of Object.keys(workflowContract.nodes) as LoorsNodeKind[]) {
  const contract = workflowContract.nodes[kind];
  const blueprint = NODE_BLUEPRINTS[kind];
  const existingPorts = new Map([...blueprint.inputs, ...blueprint.outputs].map((port) => [port.id, port]));
  const toPort = (id: string): PortSpec => existingPorts.get(id) ?? {
    id,
    label: id,
    kind: id === "exec" ? "exec"
      : id === "model_ref" ? "model"
      : id === "skill_ref" ? "skill"
      : id === "mcp_ref" ? "mcp"
      : id === "true" || id === "pass" || id === "approved" || id.startsWith("branch_") ? "true"
      : id === "false" || id === "fail" || id === "rejected" || id === "error" || id === "fallback" ? "false"
      : id === "retry" || id === "feedback" || id === "exhausted" ? "retry"
      : "data",
  };
  blueprint.inputs = contract.inputs.map(toPort);
  blueprint.outputs = contract.outputs.map(toPort);
}
