# 8. Human gates

A `human_gate` node pauses a run until a person approves or rejects. Outputs: `approved` and `rejected`. The decision is audited, stored durably and available to later nodes.

## Basic settings

| Setting | Meaning |
| :--- | :--- |
| `message` | What the reviewer is asked |
| `previewTemplate` | Text shown with the request (templates allowed) |
| `timeoutMinutes` | Expiry, counted from the first time the gate opened (0 = never) |
| `includeDiffInMessage` | Add the Git diff to the notification |
| `telegramBotToken`, `telegramChatId` | Decide over Telegram: reply `aprobar CODE` or `rechazar CODE: reason` |
| `emailTo`, `emailSmtpHost`, `emailImapHost`, … | Decide over e-mail: a message with a code and links; reply with the code |

On the CLI, `--on-human-gate fail|approve|reject` answers gates without a person (default `fail`). Every outcome is appended to `gate_decisions.jsonl` (override `LOORS_GATE_AUDIT_LOG`, disable with `off`).

After the gate, variables describe it: `{{gate_code}}`, `{{gate_request_id}}`, `{{gate_recipients}}`, `{{gate_sent_at}}`, `{{gate_outcome}}` (`pending`, `approved`, `rejected`, `expired`, `cancelled`), `{{gate_channel}}`, `{{gate_decided_by}}`, `{{gate_feedback}}`.

## Durability

A gate is stored in `loors.db` before anyone is notified, with an absolute deadline. If the process restarts the resumed run finds the same gate: same request id (the code in a message stays valid; the message is re-sent as a reminder) and same deadline. An answer given while the server was down (`resolve_human_gate`) is applied the moment the run resumes. The first answer wins. Replies through Telegram or e-mail are read only by a running process, and a graceful stop (`SIGTERM`) cancels runs that are waiting.

## Forms

Ask the reviewer to fill in data instead of only clicking approve.

| Setting | Meaning |
| :--- | :--- |
| `formSchema` | JSON Schema object. Flat fields: text, number, integer, boolean, `enum`; `maxLength` > 200 or `format: "textarea"` gives a text area. An approval is refused unless it carries valid `data` |
| `formDefaults` | JSON object pre-filling the form; may use `{{variables}}` (for example what an extraction node read) |

The submitted data reaches later nodes as `{{gate_data}}` and the reviewer's corrections as `{{gate_diff}}` (`{"field": {"from": …, "to": …}}`); both are stored and written to the gate audit log. Forms are answered in the panel (Telegram/e-mail replies carry no form data). Validation runs on the server whichever door the decision uses.

## Four eyes

`fourEyes: true` stops whoever started the run from deciding its gate. The check uses the verified identity (token id, `studio:<user>`); a decision without identity is refused, and a link decision counts as the same person (`link:ana` ≡ `ana`). Runs started by a trigger count as started by that service, so any person may decide. In the single-user desktop app everything is started by the same person: do not enable it there.

## Service levels (SLA)

| Setting | Meaning |
| :--- | :--- |
| `remindAfterMinutes` | Reminder (0/empty = none; fractions allowed) |
| `escalateAfterMinutes` | Escalation; must be later than the reminder |
| `escalateEmailTo` | Escalation recipients (empty = the gate's own) |
| `timeoutMinutes` | Expiry |
| `businessHours` | e.g. `Mon-Fri 09:00-18:00`, `Mon,Wed-Fri 08:00-16:00` (Spanish day names work); when set, the three times count working time only |
| `timeZone` | IANA zone of the working hours (default: the server's) |
| `holidays` / `holidaysFile` | `YYYY-MM-DD` list and/or an iCalendar file whose all-day events are holidays |

Times are measured from when the gate first opened, so they survive restarts: a notice already sent is not repeated, and one that became overdue while the server was down is sent on return (an overdue escalation replaces the reminder). Each notice is recorded once, emitted as a `human_gate_sla` event, written to the gate audit log (`reminder` / `escalated`) and e-mailed when the gate has e-mail recipients. `list_pending_gates` returns `sla_stage` and the gate dialog shows a banner. An invalid SLA (for example escalation before the reminder) fails the run when it reaches the gate.

Not covered: delegation and absences, directory-based substitutes, Telegram/Slack reminders, e-mail for form gates, multi-day or recurring calendar events.

## Approval links

The notification e-mail can carry two single-use links, **Approve** and **Reject**.

| Setting | Meaning |
| :--- | :--- |
| `LOORS_APPROVAL_LINK_SECRET` (server) | Signing secret, at least 32 characters; without it no link is issued |
| `LOORS_PUBLIC_URL` (server) | Address people reach the server at (`https://…`; `http://` on loopback only). A gate may override it with `approvalLinkBaseUrl` |

Behaviour: each recipient gets their own e-mail and links; the decision is recorded as `link:<address>` (channel `link`) and the four-eyes rule applies. Opening a link (`GET`) only shows a confirmation page, so mail scanners cannot decide; pressing the button (`POST`) decides. A link works once; Approve and Reject of one message are independent and after a decision both read "already decided". Links expire with the gate (or after 24 h if it never expires). Forged, tampered, expired or unknown links all give the same 404. A gate with a form cannot be approved from a link (it can be rejected). The route needs no API token and is audited as `approval_link`.

Not covered: revoking one gate's links early, links in Telegram/Slack, a rate limit beyond the gateway's.

## Where people decide

- **Inbox** ([chapter 9](09-operators.md)): the gates waiting for you, with forms, four-eyes notes and SLA state.
- **The gate dialog** in the Studio.
- **E-mail** (links or reply with the code) and **Telegram** (reply with the code).
- **API**: `list_pending_gates`, `resolve_human_gate` (roles `approver` and up).
