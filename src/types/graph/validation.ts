import type { GraphValidationIssue, LoorsFlowEdge, LoorsFlowNode } from "../graph";
import workflowContract from "../workflow-contract.json" with { type: "json" };

const REQUIRED_CONFIG = Object.fromEntries(
  Object.entries(workflowContract.nodes).flatMap(([kind, spec]) =>
    "requiredConfig" in spec ? [[kind, spec.requiredConfig as string[]]] : []),
);

/** Older forms, written as today's: same as `current_form` in the engine. */
function currentForm(expression: string) {
  const expr = expression.trim();
  if (expr.startsWith("contains:")) return `output contains ${expr.slice("contains:".length).trim()}`;
  const legacy = /^(exit_code|iteration)\s*(==|!=|<=|>=|<|>)\s*(.*)$/.exec(expr);
  return legacy ? `${legacy[1]} ${legacy[2]} ${legacy[3].trim()}` : expr;
}

/** Same grammar as `is_valid_condition` in the engine. Blank means `exit_code == 0`. */
export function isValidCondition(expression: string) {
  const expr = currentForm(expression);
  if (expr.startsWith("{{")) {
    const match = /^\{\{(?=[^{}]*[^{}\s])[^{}]*\}\}\s*(?:(==|!=|>=|<=|>|<|contains)\s*(\S[\s\S]*)|is(?: not)? empty$)/.exec(expr);
    if (!match) return false;
    const [, operator, value = ""] = match;
    if (!operator || !/^[<>]/.test(operator) || value.includes("{{")) return true;
    return Number.isFinite(Number(value.replace(/^(["'])(.*)\1$/, "$2")));
  }
  return expr === ""
    || /^(output|stdout|stderr|agent_output) contains/.test(expr)
    || /^(exit_code (==|!=)\s*-?\d+|iteration (<=|>=|==|<|>)\s*\d+)$/.test(expr);
}

export function validateGraphBeforeRun(
  nodes: LoorsFlowNode[],
  edges: LoorsFlowEdge[],
  locale: "en" | "es" = "en",
): GraphValidationIssue[] {
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const issues: GraphValidationIssue[] = [];
  const taskInput = nodes.find((n) => n.data.kind === "task_input");
  const triggerNode = nodes.find((n) => n.data.kind === "trigger");
  if (!taskInput && !triggerNode) {
    issues.push({
      nodeId: nodes[0]?.id ?? "",
      title: L("Flow", "Flujo"),
      message: L("Add an input node (Task Input or Trigger).", "Falta un nodo de entrada (Task Input o Trigger)."),
    });
  }
  if (triggerNode) {
    const hasOut = edges.some((e) => e.source === triggerNode.id && (!e.sourceHandle || e.sourceHandle === "exec"));
    if (!hasOut) {
      issues.push({
        nodeId: triggerNode.id,
        title: triggerNode.data.title,
        message: L("Connect the Trigger's 'exec' output to the next step.", "Conecta la salida 'exec' del Trigger al siguiente paso."),
        port: { direction: "output", id: "exec" },
      });
    }
    const tType = String(triggerNode.data.config.triggerType ?? "webhook");
    const isTokenValidOrEnv = (raw: string) =>
      /\$\{[A-Za-z_][A-Za-z0-9_]*\}/.test(raw) || raw.length >= 32;
    if (tType === "webhook") {
      const tok = String(triggerNode.data.config.webhookToken ?? "").trim();
      if (!tok || !isTokenValidOrEnv(tok)) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L(
            "Enter a webhook Bearer token (min 32 chars) or ${LOORS_WEBHOOK_TOKEN}.",
            "Introduce un token Bearer para el Webhook (mín. 32 caracteres) o ${LOORS_WEBHOOK_TOKEN}."
          ),
          field: "webhookToken",
        });
      }
    } else if (tType === "cron") {
      const expr = String(triggerNode.data.config.cronExpr ?? "").trim();
      const validShorthand = ["@hourly", "@daily", "@midnight", "@weekly", "@monthly"].includes(
        expr.toLowerCase()
      );
      const validFields = expr.split(/\s+/).filter(Boolean).length === 5;
      if (!expr || (!validShorthand && !validFields)) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L(
            "Enter a valid 5-field UTC cron expression (e.g. 0 * * * *) or @hourly / @daily.",
            "Introduce una expresión cron UTC de 5 campos (ej. 0 * * * *) o @hourly / @daily."
          ),
          field: "cronExpr",
        });
      }
    } else if (tType === "slack") {
      if (!String(triggerNode.data.config.slackAppToken ?? "").trim()) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L(
            "Enter the Slack app-level token (xapp-…) or ${SLACK_APP_TOKEN}.",
            "Introduce el token de aplicación de Slack (xapp-…) o ${SLACK_APP_TOKEN}."
          ),
          field: "slackAppToken",
        });
      }
      if (!String(triggerNode.data.config.slackAllowedChannels ?? "").trim() && !String(triggerNode.data.config.slackAllowedUsers ?? "").trim()) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L(
            "Enter at least one allowed Slack channel or user ID.",
            "Introduce al menos un canal o usuario de Slack permitido."
          ),
          field: "slackAllowedChannels",
        });
      }
    } else if (tType === "telegram") {
      if (!String(triggerNode.data.config.botToken ?? "").trim()) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L(
            "Enter the Telegram bot token (@BotFather) or ${TELEGRAM_BOT_TOKEN}.",
            "Introduce el Bot Token de Telegram (@BotFather) o ${TELEGRAM_BOT_TOKEN}."
          ),
          field: "botToken",
        });
      }
      if (!String(triggerNode.data.config.allowedChatId ?? "").trim()) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L(
            "Enter at least one allowed Telegram Chat ID (or ${TELEGRAM_CHAT_ID}).",
            "Introduce al menos un Chat ID permitido de Telegram (o ${TELEGRAM_CHAT_ID})."
          ),
          field: "allowedChatId",
        });
      }
    } else if (tType === "email") {
      const mode = String(triggerNode.data.config.emailMode ?? "webhook");
      if (mode === "imap") {
        if (!String(triggerNode.data.config.imapHost ?? "").trim()) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L("Enter the IMAP server host (e.g. imap.gmail.com).", "Introduce el servidor IMAP (ej. imap.gmail.com)."),
            field: "imapHost",
          });
        }
        if (!String(triggerNode.data.config.imapUser ?? "").trim()) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L("Enter the IMAP username / email address.", "Introduce el usuario o email de la cuenta IMAP."),
            field: "imapUser",
          });
        }
        if (!String(triggerNode.data.config.imapPassword ?? "").trim()) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L("Enter the IMAP password or ${ENV_VAR}.", "Introduce la contraseña IMAP o ${ENV_VAR}."),
            field: "imapPassword",
          });
        }
      } else if (mode === "poll_api") {
        if (!String(triggerNode.data.config.emailPollUrl ?? "").trim()) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L(
              "Enter the HTTPS mailbox JSON API URL to poll for incoming emails.",
              "Introduce la URL HTTPS de la API JSON del buzón para consultar correos."
            ),
            field: "emailPollUrl",
          });
        }
      } else {
        const tok = String(triggerNode.data.config.emailAuthToken ?? "").trim();
        if (!tok || !isTokenValidOrEnv(tok)) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L(
              "Enter an email webhook Bearer token (min 32 chars) or ${LOORS_EMAIL_TOKEN}.",
              "Introduce un token Bearer para el webhook de Email (mín. 32 caracteres) o ${LOORS_EMAIL_TOKEN}."
            ),
            field: "emailAuthToken",
          });
        }
      }
    }
  }
  if (taskInput) {
    const ws = String(taskInput.data.config.workspace ?? "").trim();
    if (!ws || ws === ".") {
      issues.push({
        nodeId: taskInput.id,
        title: taskInput.data.title,
        message: L("Choose a valid project folder (Workspace).", "Elige una carpeta de proyecto (Workspace) válida."),
        field: "workspace",
      });
    }
    const hasOut = edges.some((e) => e.source === taskInput.id && (!e.sourceHandle || e.sourceHandle === "exec"));
    if (!hasOut) {
      issues.push({
        nodeId: taskInput.id,
        title: taskInput.data.title,
        message: L("Connect Task Input's 'exec' output to the first step.", "Conecta la salida 'exec' de Task Input al primer paso."),
        port: { direction: "output", id: "exec" },
      });
    }
  }

  for (const n of nodes) {
    for (const key of REQUIRED_CONFIG[n.data.kind] ?? []) {
      if (!String(n.data.config[key] ?? "").trim()) {
        issues.push({
          nodeId: n.id,
          title: n.data.title,
          field: key as GraphValidationIssue["field"],
          message: L(`Fill in the required setting '${key}'.`, `Rellena el ajuste obligatorio '${key}'.`),
        });
      }
    }
    if (n.data.kind === "condition" && !isValidCondition(String(n.data.config.expression ?? ""))) {
      issues.push({
        nodeId: n.id,
        title: n.data.title,
        field: "expression",
        message: L(
          "This condition is not understood. Use {{node:Step.total}} > 1000, exit_code == 0 or stdout contains \"text\".",
          "No se entiende esta condición. Usa {{node:Paso.total}} > 1000, exit_code == 0 o stdout contains \"texto\".",
        ),
      });
    }
    if (n.data.kind === "local_model") {
      const mp = String(n.data.config.modelPath ?? "").trim();
      if (!mp || mp === "models/qwen2.5-coder-7b-instruct-q4_k_m.gguf") {
        issues.push({
          nodeId: n.id,
          title: n.data.title,
          message: L("Select a local GGUF model or a cloud/API model in this node.", "Selecciona un modelo GGUF local o un modelo Cloud/API en este nodo."),
          field: "modelPath",
        });
      }
    }
    if (n.data.kind === "agent" || n.data.kind === "llm_judge" || n.data.kind === "llm_dispatcher"
      || (n.data.kind === "custom" && n.data.config.runner === "prompt")) {
      const hasModel = edges.some(
        (e) => e.target === n.id && e.targetHandle === "model_ref"
      );
      if (!hasModel) {
        issues.push({
          nodeId: n.id,
          title: n.data.title,
          message: L("Connect a Model node to the 'model' port.", "Falta conectar un nodo Model al puerto 'model'."),
          port: { direction: "input", id: "model_ref" },
        });
      }
    }
    if (n.data.kind === "email") {
      const act = String(n.data.config.action ?? "send");
      if (act === "fetch" || (act === "draft" && String(n.data.config.imapHost ?? "").trim())) {
        for (const field of ["imapUser", "imapPassword"] as const) {
          if (!String(n.data.config[field] ?? "").trim()) {
            issues.push({ nodeId: n.id, title: n.data.title, field, message: field === "imapUser"
              ? L("Enter the IMAP username.", "Introduce el usuario IMAP.")
              : L("Enter the IMAP password or ${ENV_VAR}.", "Introduce la contraseña IMAP o ${ENV_VAR}.") });
          }
        }
        if (!String(n.data.config.imapHost ?? "").trim()) {
          issues.push({
            nodeId: n.id,
            title: n.data.title,
            message: L("Enter the IMAP server host.", "Introduce el servidor IMAP."),
            field: "imapHost",
          });
        }
      } else if (act === "send") {
        if (!String(n.data.config.smtpHost ?? "").trim()) {
          issues.push({
            nodeId: n.id,
            title: n.data.title,
            message: L("Enter the SMTP server host.", "Introduce el servidor SMTP."),
            field: "smtpHost",
          });
        }
        if (!String(n.data.config.to ?? "").trim()) {
          issues.push({
            nodeId: n.id,
            title: n.data.title,
            message: L("Enter at least one recipient in 'To'.", "Introduce al menos un destinatario en 'Para (To)'."),
            field: "emailTo",
          });
        }
      } else if (act === "draft") {
        if (!String(n.data.config.imapHost ?? "").trim() && !String(n.data.config.emlPath ?? "").trim()) {
          issues.push({
            nodeId: n.id,
            title: n.data.title,
            message: L("Configure an IMAP host (Drafts) or a workspace .eml path.", "Configura un servidor IMAP (Drafts) o una ruta .eml en el workspace."),
            field: "imapHost",
          });
        }
      }
    }
    if (n.data.kind === "verifier") {
      const phase = String(n.data.config.phase ?? "check");
      const runner = String(n.data.config.runner ?? "command");
      if (phase !== "baseline" && (runner === "command" || runner === "rerun") && !String(n.data.config.command ?? "").trim()) {
        issues.push({
          nodeId: n.id,
          title: n.data.title,
          message: L("Enter the command that checks the result (tests, or a script that prints SCORE: n).", "Introduce el comando que comprueba el resultado (tests, o un script que imprima SCORE: n)."),
          field: "command",
        });
      }
    }
    if (n.data.kind === "loop_guard") {
      const hasRetry = edges.some(
        (e) => e.source === n.id && e.sourceHandle === "retry"
      );
      if (!hasRetry) {
        issues.push({
          nodeId: n.id,
          title: n.data.title,
          message: L("Connect the Loop Guard's 'retry' port back to an earlier step to close the loop.", "Conecta el puerto 'retry' del Loop Guard hacia atrás para cerrar el bucle."),
          port: { direction: "output", id: "retry" },
        });
      }
    }
  }
  return issues;
}

