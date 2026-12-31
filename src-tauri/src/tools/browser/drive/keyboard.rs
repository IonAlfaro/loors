//! Pressing keys and shortcuts.

use crate::tools::browser::conn::Cdp;
use serde_json::json;

/// Key, code and virtual key code a page needs to treat a key press as a real one (Enter submits,
/// Tab moves focus...). A bare `key` name is ignored by many pages.
pub(super) fn key_event_fields(key: &str) -> (String, String, u32, Option<String>) {
    let named = |code: &str, vk: u32, text: Option<&str>| {
        (
            key.to_string(),
            code.to_string(),
            vk,
            text.map(str::to_string),
        )
    };
    match key {
        "Enter" => named("Enter", 13, Some("\r")),
        "Tab" => named("Tab", 9, None),
        "Escape" | "Esc" => ("Escape".into(), "Escape".into(), 27, None),
        "Backspace" => named("Backspace", 8, None),
        "Delete" => named("Delete", 46, None),
        "ArrowUp" => named("ArrowUp", 38, None),
        "ArrowDown" => named("ArrowDown", 40, None),
        "ArrowLeft" => named("ArrowLeft", 37, None),
        "ArrowRight" => named("ArrowRight", 39, None),
        "Home" => named("Home", 36, None),
        "End" => named("End", 35, None),
        "PageUp" => named("PageUp", 33, None),
        "PageDown" => named("PageDown", 34, None),
        " " | "Space" => (" ".into(), "Space".into(), 32, Some(" ".into())),
        "Insert" => named("Insert", 45, None),
        f if f.len() >= 2
            && f.starts_with('F')
            && f[1..]
                .parse::<u32>()
                .map(|n| (1..=12).contains(&n))
                .unwrap_or(false) =>
        {
            let n: u32 = f[1..].parse().unwrap_or(1);
            named(f, 111 + n, None)
        }
        single if single.chars().count() == 1 => {
            let c = single.chars().next().unwrap_or(' ');
            let upper = c.to_ascii_uppercase();
            let code = if c.is_ascii_alphabetic() {
                format!("Key{upper}")
            } else if c.is_ascii_digit() {
                format!("Digit{c}")
            } else {
                String::new()
            };
            let vk = if c.is_ascii_alphanumeric() {
                upper as u32
            } else {
                0
            };
            (single.to_string(), code, vk, Some(single.to_string()))
        }
        other => (other.to_string(), other.to_string(), 0, None),
    }
}

pub(super) const MOD_ALT: u32 = 1;
pub(super) const MOD_CTRL: u32 = 2;
pub(super) const MOD_META: u32 = 4;
pub(super) const MOD_SHIFT: u32 = 8;

/// Splits a combination such as `Control+Shift+A` or `ControlOrMeta+a` into its modifier mask and
/// the key that is pressed with them. A lone `+` is the plus key.
pub(super) fn parse_key_combo(combo: &str) -> (u32, String) {
    let combo = combo.trim();
    if combo == "+" || !combo.contains('+') {
        return (0, combo.to_string());
    }
    let (head, last) = match combo.strip_suffix('+') {
        Some(rest) => (rest.trim_end_matches('+'), "+"),
        None => match combo.rsplit_once('+') {
            Some((h, l)) => (h, l),
            None => ("", combo),
        },
    };
    let mut mask = 0;
    for part in head.split('+').filter(|p| !p.is_empty()) {
        mask |= match part.to_ascii_lowercase().as_str() {
            "control" | "ctrl" => MOD_CTRL,
            "shift" => MOD_SHIFT,
            "alt" | "option" => MOD_ALT,
            "meta" | "cmd" | "command" | "super" => MOD_META,
            "controlormeta" | "cmdorctrl" => {
                if cfg!(target_os = "macos") {
                    MOD_META
                } else {
                    MOD_CTRL
                }
            }
            _ => 0,
        };
    }
    (mask, last.to_string())
}

/// Editing commands the browser runs for a shortcut; headless Chromium does not map the key chord to
/// them by itself.
pub(super) fn shortcut_commands(key: &str, modifiers: u32) -> Vec<&'static str> {
    if modifiers & (MOD_CTRL | MOD_META) == 0 {
        return Vec::new();
    }
    let shift = modifiers & MOD_SHIFT != 0;
    match key.to_ascii_lowercase().as_str() {
        "a" => vec!["selectAll"],
        "c" => vec!["copy"],
        "x" => vec!["cut"],
        "v" => vec!["paste"],
        "z" if shift => vec!["redo"],
        "z" => vec!["undo"],
        "y" => vec!["redo"],
        _ => Vec::new(),
    }
}

/// A real key press (down and up) with the codes pages expect, including chords like `Control+A`.
pub(super) async fn press_key(cdp: &mut Cdp, combo: &str) {
    let (modifiers, key) = parse_key_combo(combo);
    let (key, code, vk, text) = key_event_fields(&key);
    // A chord with Control or Meta is a command, not typed text.
    let text = if modifiers & (MOD_CTRL | MOD_META | MOD_ALT) != 0 {
        None
    } else {
        text
    };
    let mut down = json!({
        "type": if text.is_some() { "keyDown" } else { "rawKeyDown" },
        "key": key, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk,
        "modifiers": modifiers,
    });
    if let Some(text) = &text {
        down["text"] = json!(text);
        down["unmodifiedText"] = json!(text);
    }
    let commands = shortcut_commands(&key, modifiers);
    if !commands.is_empty() {
        down["commands"] = json!(commands);
    }
    let _ = cdp.call("Input.dispatchKeyEvent", down).await;
    let _ = cdp
        .call(
            "Input.dispatchKeyEvent",
            json!({ "type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk, "modifiers": modifiers }),
        )
        .await;
}
