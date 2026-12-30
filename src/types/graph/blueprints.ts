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
    description: "Define la tarea inicial y el workspace del proyecto.",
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
    description:
      "Inicia el flujo de trabajo automáticamente mediante Cron, intervalo, Webhook HTTP, Bot de Telegram o Email entrante.",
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
      payloadTemplate: "Evento recibido en Trigger.",
    },
  },
  workspace: {
    kind: "workspace",
    label: "Workspace / Project",
    accent: "var(--node-technical)",
    description:
      "Carpeta de proyecto conectable: conéctala a Agent/Shell/RAG (workspace) o úsala en línea (exec) para cambiar de proyecto en mitad del flujo.",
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
    description: "Carga un modelo GGUF en el runtime embebido de llama.cpp.",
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
    description: "Conecta una skill (SKILL.md o en línea) a un Agent (inject u on_demand).",
    inputs: [],
    outputs: [{ id: "skill_ref", label: "skill", kind: "skill" }],
    defaultConfig: {
      mode: "inject",
      skillPath: "",
      description: "Reglas e instrucciones especializadas para el agente",
      inlineInstructions: "",
    },
  },
  mcp_server: {
    kind: "mcp_server",
    label: "MCP Server",
    accent: "var(--node-mcp)",
    description: "Conecta un servidor MCP por stdio (Jira, GitHub, Postgres, Playwright...) a un agente.",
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
    description: "Ejecuta un agente con herramientas de código, skills y MCP conectados.",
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
    description: "Ejecuta un comando de terminal (tests, build, lint) y captura stdout/stderr.",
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
    description: "Evalúa una condición y bifurca el flujo en true o false.",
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
    description: "Controla el límite de iteraciones e inyecta feedback de vuelta al agente.",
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
      feedbackTemplate: "Los tests fallaron. Corrige el código usando este error:\n{{stderr}}",
    },
  },
  git_checkpoint: {
    kind: "git_checkpoint",
    label: "Git Snapshot",
    accent: "var(--node-technical)",
    description: "Captura git diff ({{git_diff}}), crea un snapshot o hace rollback seguro.",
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
    description:
      "Índice RAG híbrido (BM25 + Embeddings semánticos) sobre código, PDFs y documentos Office con citas de página/cláusula.",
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
    description: "Compacta y formatea el contexto entre iteraciones para evitar saturación.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      maxChars: 4000,
      template:
        "Objetivo: {{prompt}}\nIteración: {{iteration}}\nÚltimo error:\n{{stderr}}\nDiff actual:\n{{git_diff}}",
    },
  },
  human_gate: {
    kind: "human_gate",
    label: "Human Gate",
    accent: "var(--node-approve)",
    description: "Pausa el flujo de trabajo para revisar el git diff y aprobar o devolver feedback.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "approved", label: "approved", kind: "true" },
      { id: "rejected", label: "feedback", kind: "retry" },
    ],
    defaultConfig: {
      message: "Revisa el diff generado. ¿Aprobamos los cambios o pedimos ajustes?",
    },
  },
  memory_file: {
    kind: "memory_file",
    label: "State File",
    accent: "var(--node-technical)",
    description: "Lee, sobrescribe o añade entradas a BACKLOG.md / DECISIONS.md ({{memory}}).",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: {
      mode: "read",
      filePath: ".loors/BACKLOG.md",
      template:
        "## Iteración {{iteration}}\n- Resultado: {{agent_output}}\n- Evaluación: {{judge_reason}}\n",
    },
  },
  llm_judge: {
    kind: "llm_judge",
    label: "LLM Judge",
    accent: "var(--node-decide)",
    description: "Evalúa calidad/mejora con IA local y decide pass (keep) o fail (revert/retry).",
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
        "Evalúa si los cambios cumplen el objetivo, pasan los tests y mejoran el proyecto sin regresiones.",
      inputTemplate:
        "Objetivo: {{prompt}}\nExit code: {{exit_code}}\nStderr:\n{{stderr}}\nDiff:\n{{git_diff}}\nMemoria:\n{{memory}}",
    },
  },
  llm_dispatcher: {
    kind: "llm_dispatcher",
    label: "LLM Router",
    accent: "var(--node-decide)",
    description: "Clasifica el contexto con IA y enruta dinámicamente el flujo hacia una de múltiples salidas.",
    inputs: [
      { id: "exec", label: "exec", kind: "exec" },
      { id: "model_ref", label: "model", kind: "model" },
    ],
    outputs: [{ id: "fallback", label: "Fallback", kind: "false" }],
    defaultConfig: {
      instructions:
        "Analiza la entrada y elige exactamente una ruta según la descripción de cada departamento o categoría.",
      inputTemplate: "{{current_prompt}}",
      reasoningEffort: "low",
      routes: DEFAULT_DISPATCHER_ROUTES,
    },
  },
  email: {
    kind: "email",
    label: "Email (IMAP / SMTP / Draft)",
    accent: "var(--node-send)",
    description:
      "Lee correos y adjuntos por IMAP, envía emails por SMTP o guarda borradores en Drafts / .eml.",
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
    description: "Conecta el flujo de trabajo con Jira, GitHub, webhooks o APIs REST ({{http_response}}).",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [
      { id: "ok", label: "ok", kind: "true" },
      { id: "error", label: "error", kind: "false" },
    ],
    defaultConfig: {
      method: "GET",
      url: "https://tu-empresa.atlassian.net/rest/api/3/issue/PROJ-123",
      headersJson: "{\n  \"Authorization\": \"Basic ${JIRA_AUTH_B64}\",\n  \"Accept\": \"application/json\"\n}",
      bodyTemplate: "",
    },
  },
  database: {
    kind: "database",
    label: "Database (SQL)",
    accent: "var(--node-technical)",
    description: "Consulta o escribe en SQLite, PostgreSQL, MySQL, SQL Server u Oracle con parámetros seguros ({{db_result}}).",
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
    description: "Ejecuta Rama A y Rama B en paralelo en git worktrees aislados (Best-of-N) y fusiona resultados.",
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
    description:
      "Equipo sincronizado de agentes especialistas con tablero de mensajes compartido (@menciones), concurrencia segura y worktrees opcionales.",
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
    description: "Ejecuta otro flujo .loors.json completo como un único bloque reutilizable.",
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
    description: "Nodo personalizado definido por el usuario (CLI, Prompt o HTTP).",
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
    description:
      "Envía resultados o alertas por Teams, Telegram, Slack, Discord, correo o Webhook HTTP.",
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
    description: "Itera sobre un array JSON o líneas de texto, emitiendo {{item}} por 'each' y cerrando por 'done'.",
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
    description: "Convierte una lista de objetos JSON en un archivo .xlsx.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "datos.xlsx", sourceTemplate: "{{agent_output}}", columnKeys: "" },
  },
  excel_rows: {
    kind: "excel_rows",
    label: "Excel Rows",
    accent: "var(--node-send)",
    description: "Añade o actualiza filas de un .xlsx que ya existe, sin cambiar su formato.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "registro.xlsx", sourceTemplate: "{{agent_output}}", sheet: "", keyColumn: "" },
  },
  cloud_file: {
    kind: "cloud_file",
    label: "Cloud File",
    accent: "var(--node-send)",
    description: "Trae un fichero de OneDrive o SharePoint a la carpeta de trabajo, o sube uno.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { connection: "", operation: "download", path: "", localPath: "", fileName: "" },
  },
  create_csv: {
    kind: "create_csv",
    label: "Create CSV",
    accent: "var(--node-send)",
    description: "Convierte una lista de objetos JSON en un archivo CSV separado por comas o puntos y comas.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "datos.csv", sourceTemplate: "{{agent_output}}", columnKeys: "", separator: "," },
  },
  create_word: {
    kind: "create_word",
    label: "Create Word",
    accent: "var(--node-send)",
    description: "Genera un .docx editable desde Markdown (o título y secciones) con estilos reales, listas y tablas.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "informe.docx", sourceTemplate: "{{agent_output}}" },
  },
  create_pdf: {
    kind: "create_pdf",
    label: "Create PDF",
    accent: "var(--node-send)",
    description: "Genera un PDF desde Markdown (o título y secciones) con títulos, listas, tablas y código.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "informe.pdf", sourceTemplate: "{{agent_output}}" },
  },
  read_document: {
    kind: "read_document",
    label: "Read Document",
    accent: "var(--node-read)",
    description:
      "Extrae texto y tablas de .pdf (con páginas y OCR automático), .docx/.doc, .odt, .xlsx/.xls, .pptx/.ppt, .epub, .csv e imágenes.",
    inputs: [{ id: "exec", label: "exec", kind: "exec" }],
    outputs: [{ id: "exec", label: "exec", kind: "exec" }],
    defaultConfig: { path: "", startPage: 0, endPage: 0 },
  },
  compare_documents: {
    kind: "compare_documents",
    label: "Compare Documents",
    accent: "var(--node-read)",
    description:
      "Compara dos documentos (.pdf, .docx, .odt, .xlsx, .txt) y genera el diff estructurado (redline) por cláusulas y páginas.",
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
    description: "Extrae un valor JSON y selecciona o renombra campos de un objeto o de cada elemento de una lista.",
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
    description: "Extrae y valida JSON estricto + claves obligatorias; enruta a 'valid' o 'invalid'.",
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
    description: "Comprueba el trabajo del agente de forma independiente: ejecuta un comando, repite el cálculo o confirma citas, y detecta manipulaciones e infracciones (tests editados, patrones prohibidos). Sale por 'pass', 'fail' o 'violation'.",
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
    description: "Guarda o lee el cuaderno de investigación del run (hipótesis, evidencia, callejones sin salida, preguntas), compartido por todos los nodos y ramas paralelas.",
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
    description: "Descarga páginas web (o toma ficheros del proyecto), las guarda como texto con su origen y fecha, las anota como fuentes del cuaderno de investigación y reindexa el conocimiento.",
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
    description: "Ejecuta Python en una sesión que conserva sus variables entre pasos (cálculos largos, datos, simulaciones). En Docker sin red, en un entorno virtual que crea Loors, en uno tuyo (venv, conda) o en el Python de este equipo.",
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
    description: "Lanza N intentos en paralelo de los pasos conectados a 'each' (cada uno con su variante y su presupuesto) y recoge los resultados para un nodo Select.",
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
    description: "Elige entre los intentos de un Parallel Map: el mejor puntuado, el primero que pasa, o los junta. Nunca elige un intento que haya incumplido una regla.",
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
    description: "Finaliza el flujo y resume iteraciones y cambios aplicados.",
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
