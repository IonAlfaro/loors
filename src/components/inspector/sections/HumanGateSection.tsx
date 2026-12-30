/** Inspector section of the human gate node. */



import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function HumanGateSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Message for human reviewer")}</span>
              <textarea
                rows={3}
                value={String(cfg.message ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { message: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Content to preview (empty = Git diff or agent output)")}</span>
              <textarea
                rows={3}
                placeholder="{{agent_output}}"
                value={String(cfg.previewTemplate ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { previewTemplate: e.target.value })
                }
              />
              <VarInserter
                onInsert={(tok) =>
                  updateNodeConfig(node.id, {
                    previewTemplate: `${String(cfg.previewTemplate ?? "")}\n${tok}`.trim(),
                  })
                }
              />
            </label>
            <label className="field">
              <span>{L("Expiration timeout in minutes (0 = no timeout)")}</span>
              <input
                type="number"
                min={0}
                max={10080}
                value={Number(cfg.timeoutMinutes ?? 0)}
                onChange={(e) =>
                  updateNodeConfig(node.id, { timeoutMinutes: Math.max(0, Number(e.target.value)) })
                }
              />
            </label>
            <div className="u-grid-2">
              <label className="field">
                <span>{L("Remind after (minutes, 0 = never)")}</span>
                <input
                  type="number"
                  min={0}
                  step="any"
                  value={Number(cfg.remindAfterMinutes ?? 0)}
                  onChange={(e) => updateNodeConfig(node.id, { remindAfterMinutes: Math.max(0, Number(e.target.value)) })}
                />
              </label>
              <label className="field">
                <span>{L("Escalate after (minutes, 0 = never)")}</span>
                <input
                  type="number"
                  min={0}
                  step="any"
                  value={Number(cfg.escalateAfterMinutes ?? 0)}
                  onChange={(e) => updateNodeConfig(node.id, { escalateAfterMinutes: Math.max(0, Number(e.target.value)) })}
                />
              </label>
            </div>
            <label className="field">
              <span>{L("Escalation e-mail recipients (comma-separated)")}</span>
              <input
                type="text"
                placeholder="boss@company.com, deputy@company.com"
                value={String(cfg.escalateEmailTo ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { escalateEmailTo: e.target.value })}
              />
            </label>
            <label className="field">
              <span>{L("Working hours for these times (optional, e.g. Mon-Fri 09:00-18:00)")}</span>
              <input
                type="text"
                placeholder="Mon-Fri 09:00-18:00"
                value={String(cfg.businessHours ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { businessHours: e.target.value })}
              />
            </label>
            {String(cfg.businessHours ?? "").trim() !== "" && (
              <div className="u-grid-2">
                <label className="field">
                  <span>{L("Time zone (IANA)")}</span>
                  <input
                    type="text"
                    placeholder="Europe/Madrid"
                    value={String(cfg.timeZone ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { timeZone: e.target.value })}
                  />
                </label>
                <label className="field">
                  <span>{L("Holidays (YYYY-MM-DD, comma-separated)")}</span>
                  <input
                    type="text"
                    value={String(cfg.holidays ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { holidays: e.target.value })}
                  />
                </label>
              </div>
            )}
            <label className="field">
              <span>{L("Form (JSON Schema, optional): the reviewer fills it in to approve")}</span>
              <textarea
                rows={5}
                placeholder={'{"type":"object","required":["total"],"properties":{"total":{"type":"number"}}}'}
                value={String(cfg.formSchema ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { formSchema: e.target.value })}
              />
            </label>
            {String(cfg.formSchema ?? "").trim() !== "" && (
              <label className="field">
                <span>{L("Pre-filled values (JSON, supports {{vars}})")}</span>
                <textarea
                  rows={3}
                  placeholder={'{"total": 0}'}
                  value={String(cfg.formDefaults ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { formDefaults: e.target.value })}
                />
              </label>
            )}
            <label className="field">
              <span>{L("Four eyes: whoever started the run cannot decide")}</span>
              <input
                type="checkbox"
                checked={cfg.fourEyes === true}
                onChange={(e) => updateNodeConfig(node.id, { fourEyes: e.target.checked })}
              />
            </label>
            <div className="hw-note">
              {L("Optional: also ask on Telegram. The reviewer replies “aprobar CODE” or “rechazar CODE: reason” (approve / reject also work). Use a dedicated bot: it cannot be the same one used by a Telegram trigger.")}
            </div>
            <label className="field">
              <span>{L("Telegram bot token (supports ${ENV_VAR})")}</span>
              <input
                type="text"
                placeholder="${TELEGRAM_GATE_BOT_TOKEN}"
                value={String(cfg.telegramBotToken ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { telegramBotToken: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Allowed chat IDs (comma-separated)")}</span>
              <input
                type="text"
                placeholder="123456789"
                value={String(cfg.telegramChatId ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { telegramChatId: e.target.value })
                }
              />
            </label>
            <div className="hw-note">
              {L("Optional: also ask by email. The reply must come from a listed address and its first line must be “aprobar CODE” or “rechazar CODE: reason”. The subject must not change. SMTP sends the request, IMAP reads the reply.")}
            </div>
            <label className="field">
              <span>{L("Email recipients (only they can reply)")}</span>
              <input
                type="text"
                placeholder={L("ana@company.com, luis@company.com")}
                value={String(cfg.emailTo ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailTo: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("From address (empty = SMTP user)")}</span>
              <input
                type="text"
                placeholder={L("loors@company.com")}
                value={String(cfg.emailFrom ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailFrom: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("SMTP host")}</span>
              <input
                type="text"
                placeholder={L("smtp.company.com")}
                value={String(cfg.emailSmtpHost ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailSmtpHost: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("SMTP port")}</span>
              <input
                type="number"
                min={1}
                max={65535}
                placeholder="587"
                value={String(cfg.emailSmtpPort ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailSmtpPort: e.target.value === "" ? undefined : Number(e.target.value) })
                }
              />
            </label>
            <label className="field">
              <span>{L("SMTP user")}</span>
              <input
                type="text"
                placeholder="${GATE_SMTP_USER}"
                value={String(cfg.emailSmtpUser ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailSmtpUser: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("SMTP password (use ${ENV_VAR})")}</span>
              <input
                type="text"
                placeholder="${GATE_SMTP_PASSWORD}"
                value={String(cfg.emailSmtpPassword ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailSmtpPassword: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("IMAP host (to read the reply)")}</span>
              <input
                type="text"
                placeholder={L("imap.company.com")}
                value={String(cfg.emailImapHost ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailImapHost: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("IMAP port")}</span>
              <input
                type="number"
                min={1}
                max={65535}
                placeholder="993"
                value={String(cfg.emailImapPort ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailImapPort: e.target.value === "" ? undefined : Number(e.target.value) })
                }
              />
            </label>
            <label className="field">
              <span>{L("IMAP user (empty = SMTP user)")}</span>
              <input
                type="text"
                placeholder=""
                value={String(cfg.emailImapUser ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailImapUser: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("IMAP password (empty = SMTP password)")}</span>
              <input
                type="text"
                placeholder=""
                value={String(cfg.emailImapPassword ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailImapPassword: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Include a content preview in the message (Telegram / email)")}</span>
              <input
                type="checkbox"
                checked={Boolean(cfg.includeDiffInMessage ?? false)}
                onChange={(e) =>
                  updateNodeConfig(node.id, { includeDiffInMessage: e.target.checked })
                }
              />
            </label>
          </>
    </>
  );
}
