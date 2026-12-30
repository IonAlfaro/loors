//! System notifications for the desktop Studio: a person who switched to another window is told
//! when a human gate is waiting, an agent asks for permission or a question, or a run ends.
//! This module is pure (it turns an event into text); showing the toast lives in `desktop.rs`.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    /// Master switch.
    pub enabled: bool,
    /// Show a toast only when the window is not focused.
    pub only_when_unfocused: bool,
    /// A human gate is waiting or escalated.
    pub gates: bool,
    /// An agent asks permission to run a tool or asks a question.
    pub agent_requests: bool,
    /// A workflow run ended.
    pub runs: bool,
    /// An agent turn finished.
    pub agent_turns: bool,
    /// `es` for Spanish text, anything else English.
    pub language: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            enabled: true,
            only_when_unfocused: true,
            gates: true,
            agent_requests: true,
            runs: true,
            agent_turns: false,
            language: "en".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub title: String,
    pub body: String,
}

fn file() -> PathBuf {
    crate::paths::loors_data_dir().join("notifications.json")
}

pub fn load() -> Prefs {
    std::fs::read_to_string(file())
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub fn save(prefs: &Prefs) -> Result<(), String> {
    let path = file();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let raw = serde_json::to_vec_pretty(prefs).map_err(|e| e.to_string())?;
    crate::safe_write::replace_file(&path, &raw).map_err(|e| e.to_string())
}

fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Notifications are short: one line, no markup, bounded.
fn brief(raw: &str, max: usize) -> String {
    let one: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= max {
        one
    } else {
        format!("{}…", one.chars().take(max).collect::<String>().trim_end())
    }
}

fn tr(es: bool, en: &str, spanish: &str) -> String {
    if es { spanish } else { en }.to_string()
}

/// `payload` is what the Studio emits as `loors://engine-event`: the event's own fields next to
/// `tabId` (`{tabId, type: "human_gate_waiting", …}`, flattened by `EngineTabEvent`).
pub fn engine_toast(payload: &Value, prefs: &Prefs) -> Option<Toast> {
    let ev = payload;
    let es = prefs.language == "es";
    match ev.get("type")?.as_str()? {
        "human_gate_waiting" if prefs.gates => {
            let node = text(ev, "node_title");
            Some(Toast {
                title: tr(
                    es,
                    "A decision is waiting for you",
                    "Hay una decisión esperando",
                ),
                body: brief(&format!("{node}: {}", text(ev, "message")), 160),
            })
        }
        "human_gate_sla" if prefs.gates => {
            let escalated = text(ev, "stage") == "escalated";
            Some(Toast {
                title: if escalated {
                    tr(es, "Decision escalated", "Decisión escalada")
                } else {
                    tr(es, "Decision still waiting", "Decisión pendiente")
                },
                body: brief(
                    &format!("{}: {}", text(ev, "node_title"), text(ev, "message")),
                    160,
                ),
            })
        }
        "run_finished" if prefs.runs => {
            let outcome = text(ev, "outcome");
            let title = match outcome.as_str() {
                "completed" => tr(es, "Run finished", "Ejecución terminada"),
                "failed" => tr(es, "Run failed", "La ejecución falló"),
                "exhausted" => tr(
                    es,
                    "Run stopped: limit reached",
                    "Ejecución detenida: límite alcanzado",
                ),
                _ => return None,
            };
            Some(Toast {
                title,
                body: brief(&text(ev, "summary"), 160),
            })
        }
        _ => None,
    }
}

/// `payload` is what the Studio emits as `loors://agent-chat-event`.
pub fn agent_toast(payload: &Value, prefs: &Prefs) -> Option<Toast> {
    let es = prefs.language == "es";
    match payload.get("type")?.as_str()? {
        "permission_requested" if prefs.agent_requests => Some(Toast {
            title: tr(
                es,
                "The agent needs your permission",
                "El agente necesita tu permiso",
            ),
            body: brief(
                &format!(
                    "{}: {}",
                    text(payload, "tool_name"),
                    text(payload, "summary")
                ),
                160,
            ),
        }),
        "question_requested" if prefs.agent_requests => Some(Toast {
            title: tr(
                es,
                "The agent has a question",
                "El agente tiene una pregunta",
            ),
            body: brief(&text(payload, "question"), 160),
        }),
        "turn_finished" if prefs.agent_turns => Some(Toast {
            title: tr(es, "The agent finished", "El agente ha terminado"),
            body: brief(&text(payload, "summary"), 160),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_waiting_gate_names_the_step_and_the_question() {
        let p = json!({"tabId":"t","type":"human_gate_waiting","node_title":"Review invoice","message":"Check\nthe total","run_id":"r"});
        let t = engine_toast(&p, &Prefs::default()).unwrap();
        assert_eq!(t.title, "A decision is waiting for you");
        assert_eq!(t.body, "Review invoice: Check the total");
        let es = Prefs {
            language: "es".into(),
            ..Prefs::default()
        };
        assert_eq!(
            engine_toast(&p, &es).unwrap().title,
            "Hay una decisión esperando"
        );
    }

    #[test]
    fn agent_permissions_and_questions_notify_and_turns_are_off_by_default() {
        let perm = json!({"type":"permission_requested","tool_name":"shell","summary":"npm test"});
        assert_eq!(
            agent_toast(&perm, &Prefs::default()).unwrap().body,
            "shell: npm test"
        );
        assert!(agent_toast(
            &json!({"type":"question_requested","question":"Which folder?"}),
            &Prefs::default()
        )
        .is_some());
        assert!(agent_toast(
            &json!({"type":"turn_finished","summary":"done"}),
            &Prefs::default()
        )
        .is_none());
        assert!(agent_toast(
            &json!({"type":"turn_finished","summary":"done"}),
            &Prefs {
                agent_turns: true,
                ..Prefs::default()
            }
        )
        .is_some());
        assert!(agent_toast(&json!({"type":"token","token":"x"}), &Prefs::default()).is_none());
    }

    #[test]
    fn runs_notify_by_outcome_and_each_kind_can_be_switched_off() {
        let done = json!({"tabId":"t","type":"run_finished","outcome":"completed","summary":"ok"});
        let cancelled =
            json!({"tabId":"t","type":"run_finished","outcome":"cancelled","summary":"x"});
        assert_eq!(
            engine_toast(&done, &Prefs::default()).unwrap().title,
            "Run finished"
        );
        assert!(
            engine_toast(&cancelled, &Prefs::default()).is_none(),
            "a person who stopped it knows"
        );
        assert!(engine_toast(
            &done,
            &Prefs {
                runs: false,
                ..Prefs::default()
            }
        )
        .is_none());
        let gate = json!({"tabId":"t","type":"human_gate_waiting","node_title":"a","message":"b"});
        assert!(engine_toast(
            &gate,
            &Prefs {
                gates: false,
                ..Prefs::default()
            }
        )
        .is_none());
    }

    #[test]
    fn long_text_is_cut_to_one_short_line() {
        let long = "word ".repeat(100);
        let p = json!({"tabId":"t","type":"run_finished","outcome":"failed","summary": long});
        let body = engine_toast(&p, &Prefs::default()).unwrap().body;
        assert!(body.chars().count() <= 161 && body.ends_with('…') && !body.contains('\n'));
    }
}
