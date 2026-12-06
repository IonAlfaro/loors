

import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function HumanGateSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Message for human reviewer", "Mensaje para el revisor humano")}</span>
              <textarea
                rows={3}
                value={String(cfg.message ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { message: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Content to preview (empty = Git diff or agent output)", "Contenido a previsualizar (vacío = Git diff o salida del agente)")}</span>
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
              <span>{L("Expiration timeout in minutes (0 = no timeout)", "Caducidad en minutos (0 = sin límite de tiempo)")}</span>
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
                <span>{L("Remind after (minutes, 0 = never)", "Recordar tras (minutos, 0 = nunca)")}</span>
                <input
                  type="number"
                  min={0}
                  step="any"
                  value={Number(cfg.remindAfterMinutes ?? 0)}
                  onChange={(e) => updateNodeConfig(node.id, { remindAfterMinutes: Math.max(0, Number(e.target.value)) })}
                />
              </label>
              <label className="field">
                <span>{L("Escalate after (minutes, 0 = never)", "Escalar tras (minutos, 0 = nunca)")}</span>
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
              <span>{L("Escalation e-mail recipients (comma-separated)", "Destinatarios del escalado por correo (separados por coma)")}</span>
              <input
                type="text"
                placeholder="boss@company.com, deputy@company.com"
                value={String(cfg.escalateEmailTo ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { escalateEmailTo: e.target.value })}
              />
            </label>
            <label className="field">
              <span>{L("Working hours for these times (optional, e.g. Mon-Fri 09:00-18:00)", "Horario laboral para estos plazos (opcional, ej. Mon-Fri 09:00-18:00)")}</span>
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
                  <span>{L("Time zone (IANA)", "Zona horaria (IANA)")}</span>
                  <input
                    type="text"
                    placeholder="Europe/Madrid"
                    value={String(cfg.timeZone ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { timeZone: e.target.value })}
                  />
                </label>
                <label className="field">
                  <span>{L("Holidays (YYYY-MM-DD, comma-separated)", "Festivos (AAAA-MM-DD, separados por coma)")}</span>
                  <input
                    type="text"
                    value={String(cfg.holidays ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { holidays: e.target.value })}
                  />
                </label>
              </div>
            )}
            <label className="field">
              <span>{L("Form (JSON Schema, optional): the reviewer fills it in to approve", "Formulario (JSON Schema, opcional): el revisor lo rellena para aprobar")}</span>
              <textarea
                rows={5}
                placeholder={'{"type":"object","required":["total"],"properties":{"total":{"type":"number"}}}'}
                value={String(cfg.formSchema ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { formSchema: e.target.value })}
              />
            </label>
            {String(cfg.formSchema ?? "").trim() !== "" && (
              <label className="field">
                <span>{L("Pre-filled values (JSON, supports {{vars}})", "Valores precargados (JSON, admite {{vars}})")}</span>
                <textarea
                  rows={3}
                  placeholder={'{"total": 0}'}
                  value={String(cfg.formDefaults ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { formDefaults: e.target.value })}
                />
              </label>
            )}
            <label className="field">
              <span>{L("Four eyes: whoever started the run cannot decide", "Cuatro ojos: quien lanzó el run no puede decidir")}</span>
              <input
                type="checkbox"
                checked={cfg.fourEyes === true}
                onChange={(e) => updateNodeConfig(node.id, { fourEyes: e.target.checked })}
              />
            </label>
            <div className="hw-note">
              {L(
                "Optional: also ask on Telegram. The reviewer replies “aprobar CODE” or “rechazar CODE: reason” (approve / reject also work). Use a dedicated bot: it cannot be the same one used by a Telegram trigger.",
                "Opcional: pedir también la decisión por Telegram. El revisor responde «aprobar CÓDIGO» o «rechazar CÓDIGO: motivo» (approve / reject también valen). Usa un bot dedicado: no puede ser el mismo que use un trigger de Telegram.",
              )}
            </div>
            <label className="field">
              <span>{L("Telegram bot token (supports ${ENV_VAR})", "Token del bot de Telegram (admite ${VAR_ENTORNO})")}</span>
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
              <span>{L("Allowed chat IDs (comma-separated)", "Chat IDs permitidos (separados por comas)")}</span>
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
              {L(
                "Optional: also ask by email. The reply must come from a listed address and its first line must be “aprobar CODE” or “rechazar CODE: reason”. The subject must not change. SMTP sends the request, IMAP reads the reply.",
                "Opcional: pedir también la decisión por correo. La respuesta debe venir de una dirección de la lista y su primera línea ser «aprobar CÓDIGO» o «rechazar CÓDIGO: motivo». El asunto no debe cambiar. SMTP envía la petición e IMAP lee la respuesta.",
              )}
            </div>
            <label className="field">
              <span>{L("Email recipients (only they can reply)", "Destinatarios del correo (solo ellos pueden responder)")}</span>
              <input
                type="text"
                placeholder="ana@empresa.com, luis@empresa.com"
                value={String(cfg.emailTo ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailTo: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("From address (empty = SMTP user)", "Remitente (vacío = usuario SMTP)")}</span>
              <input
                type="text"
                placeholder="loors@empresa.com"
                value={String(cfg.emailFrom ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailFrom: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("SMTP host", "Servidor SMTP")}</span>
              <input
                type="text"
                placeholder="smtp.empresa.com"
                value={String(cfg.emailSmtpHost ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailSmtpHost: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("SMTP port", "Puerto SMTP")}</span>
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
              <span>{L("SMTP user", "Usuario SMTP")}</span>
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
              <span>{L("SMTP password (use ${ENV_VAR})", "Contraseña SMTP (usa ${VAR_ENTORNO})")}</span>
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
              <span>{L("IMAP host (to read the reply)", "Servidor IMAP (para leer la respuesta)")}</span>
              <input
                type="text"
                placeholder="imap.empresa.com"
                value={String(cfg.emailImapHost ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { emailImapHost: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("IMAP port", "Puerto IMAP")}</span>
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
              <span>{L("IMAP user (empty = SMTP user)", "Usuario IMAP (vacío = usuario SMTP)")}</span>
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
              <span>{L("IMAP password (empty = SMTP password)", "Contraseña IMAP (vacía = contraseña SMTP)")}</span>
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
              <span>{L("Include a content preview in the message (Telegram / email)", "Incluir vista previa del contenido en el mensaje (Telegram / correo)")}</span>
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
