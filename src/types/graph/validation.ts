/** Shared model selection rules for this module. */
import { LEGACY_EXAMPLE_MODEL_PATH } from "../../lib/modelSelection.ts";
import type { GraphValidationIssue, LoorsFlowEdge, LoorsFlowNode } from "../graph";
import workflowContract from "../workflow-contract.json" with { type: "json" };
import { translator, type Locale } from "../../translations/translate.ts";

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
  locale: Locale = "en",
): GraphValidationIssue[] {
  const L = translator(locale);
  const issues: GraphValidationIssue[] = [];
  const taskInput = nodes.find((n) => n.data.kind === "task_input");
  const triggerNode = nodes.find((n) => n.data.kind === "trigger");
  if (!taskInput && !triggerNode) {
    issues.push({
      nodeId: nodes[0]?.id ?? "",
      title: L("Flow"),
      message: L("Add an input node (Task Input or Trigger)."),
    });
  }
  if (triggerNode) {
    const hasOut = edges.some((e) => e.source === triggerNode.id && (!e.sourceHandle || e.sourceHandle === "exec"));
    if (!hasOut) {
      issues.push({
        nodeId: triggerNode.id,
        title: triggerNode.data.title,
        message: L("Connect the Trigger's 'exec' output to the next step."),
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
          message: L("Enter a webhook Bearer token (min 32 chars) or ${LOORS_WEBHOOK_TOKEN}."),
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
          message: L("Enter a valid 5-field UTC cron expression (e.g. 0 * * * *) or @hourly / @daily."),
          field: "cronExpr",
        });
      }
    } else if (tType === "slack") {
      if (!String(triggerNode.data.config.slackAppToken ?? "").trim()) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L("Enter the Slack app-level token (xapp-…) or ${SLACK_APP_TOKEN}."),
          field: "slackAppToken",
        });
      }
      if (!String(triggerNode.data.config.slackAllowedChannels ?? "").trim() && !String(triggerNode.data.config.slackAllowedUsers ?? "").trim()) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L("Enter at least one allowed Slack channel or user ID."),
          field: "slackAllowedChannels",
        });
      }
    } else if (tType === "telegram") {
      if (!String(triggerNode.data.config.botToken ?? "").trim()) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L("Enter the Telegram bot token (@BotFather) or ${TELEGRAM_BOT_TOKEN}."),
          field: "botToken",
        });
      }
      if (!String(triggerNode.data.config.allowedChatId ?? "").trim()) {
        issues.push({
          nodeId: triggerNode.id,
          title: triggerNode.data.title,
          message: L("Enter at least one allowed Telegram Chat ID (or ${TELEGRAM_CHAT_ID})."),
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
            message: L("Enter the IMAP server host (e.g. imap.gmail.com)."),
            field: "imapHost",
          });
        }
        if (!String(triggerNode.data.config.imapUser ?? "").trim()) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L("Enter the IMAP username / email address."),
            field: "imapUser",
          });
        }
        if (!String(triggerNode.data.config.imapPassword ?? "").trim()) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L("Enter the IMAP password or ${ENV_VAR}."),
            field: "imapPassword",
          });
        }
      } else if (mode === "poll_api") {
        if (!String(triggerNode.data.config.emailPollUrl ?? "").trim()) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L("Enter the HTTPS mailbox JSON API URL to poll for incoming emails."),
            field: "emailPollUrl",
          });
        }
      } else {
        const tok = String(triggerNode.data.config.emailAuthToken ?? "").trim();
        if (!tok || !isTokenValidOrEnv(tok)) {
          issues.push({
            nodeId: triggerNode.id,
            title: triggerNode.data.title,
            message: L("Enter an email webhook Bearer token (min 32 chars) or ${LOORS_EMAIL_TOKEN}."),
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
        message: L("Choose a valid project folder (Workspace)."),
        field: "workspace",
      });
    }
    const hasOut = edges.some((e) => e.source === taskInput.id && (!e.sourceHandle || e.sourceHandle === "exec"));
    if (!hasOut) {
      issues.push({
        nodeId: taskInput.id,
        title: taskInput.data.title,
        message: L("Connect Task Input's 'exec' output to the first step."),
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
          message: L("Fill in the required setting '{key}'.", { key }),
        });
      }
    }
    if (n.data.kind === "condition" && !isValidCondition(String(n.data.config.expression ?? ""))) {
      issues.push({
        nodeId: n.id,
        title: n.data.title,
        field: "expression",
        message: L("This condition is not understood. Use {{node:Step.total}} > 1000, exit_code == 0 or stdout contains \"text\"."),
      });
    }
    if (n.data.kind === "local_model") {
      const mp = String(n.data.config.modelPath ?? "").trim();
      if (!mp || mp === LEGACY_EXAMPLE_MODEL_PATH) {
        issues.push({
          nodeId: n.id,
          title: n.data.title,
          message: L("Select a local GGUF model or a cloud/API model in this node."),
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
          message: L("Connect a Model node to the 'model' port."),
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
              ? L("Enter the IMAP username.")
              : L("Enter the IMAP password or ${ENV_VAR}.") });
          }
        }
        if (!String(n.data.config.imapHost ?? "").trim()) {
          issues.push({
            nodeId: n.id,
            title: n.data.title,
            message: L("Enter the IMAP server host."),
            field: "imapHost",
          });
        }
      } else if (act === "send") {
        if (!String(n.data.config.smtpHost ?? "").trim()) {
          issues.push({
            nodeId: n.id,
            title: n.data.title,
            message: L("Enter the SMTP server host."),
            field: "smtpHost",
          });
        }
        if (!String(n.data.config.to ?? "").trim()) {
          issues.push({
            nodeId: n.id,
            title: n.data.title,
            message: L("Enter at least one recipient in 'To'."),
            field: "emailTo",
          });
        }
      } else if (act === "draft") {
        if (!String(n.data.config.imapHost ?? "").trim() && !String(n.data.config.emlPath ?? "").trim()) {
          issues.push({
            nodeId: n.id,
            title: n.data.title,
            message: L("Configure an IMAP host (Drafts) or a workspace .eml path."),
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
          message: L("Enter the command that checks the result (tests, or a script that prints SCORE: n)."),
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
          message: L("Connect the Loop Guard's 'retry' port back to an earlier step to close the loop."),
          port: { direction: "output", id: "retry" },
        });
      }
    }
  }
  return issues;
}

