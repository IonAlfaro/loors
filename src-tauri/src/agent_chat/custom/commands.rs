//! Commands: a request that is written once and sent with `/name`.

use super::*;

/// What the agent is asked for by the commands that come with Loors.
const BUILT_IN: [(&str, &str, &str, &str); 2] = [
    (
        "review",
        "Review changes and report the problems they bring",
        "[commit, branch or pull request]",
        include_str!("review.md"),
    ),
    (
        "init",
        "Write or improve the AGENTS.md of the project",
        "[what it should say]",
        include_str!("init.md"),
    ),
];

/// These belong to the agent itself.
const RESERVED: [&str; 5] = ["chat", "plan", "agent", "resume", "approve"];

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandSummary {
    pub name: String,
    pub description: String,
    /// What can be written after it.
    pub hint: String,
    /// `loors`, `project` or `user`.
    pub source: &'static str,
}

fn files(workspace: &str) -> Vec<CustomFile> {
    let mut files = find(workspace, "commands");
    files.retain(|file| !RESERVED.contains(&file.name.as_str()));
    files
}

/// Every command that can be used in a project.
pub fn list_commands(workspace: &str) -> Vec<CommandSummary> {
    let files = files(workspace);
    let own = BUILT_IN
        .iter()
        .filter(|(name, ..)| !files.iter().any(|file| file.name == *name))
        .map(|(name, description, hint, _)| CommandSummary {
            name: (*name).to_owned(),
            description: (*description).to_owned(),
            hint: (*hint).to_owned(),
            source: "loors",
        });
    let mut commands: Vec<_> = own.collect();
    commands.extend(files.iter().map(|file| CommandSummary {
        name: file.name.clone(),
        description: file.description(),
        hint: file.field("argument-hint").unwrap_or_default().to_owned(),
        source: file.source,
    }));
    commands
}

/// What a message that starts with a command asks for; `None` when it does not have one.
pub(in super::super) fn expand_command(workspace: &str, typed: &str) -> Option<String> {
    let typed = typed.trim().strip_prefix('/')?;
    let (name, rest) = typed.split_once(char::is_whitespace).unwrap_or((typed, ""));
    if RESERVED.contains(&name) {
        return None;
    }
    if let Some(file) = files(workspace).into_iter().find(|file| file.name == name) {
        let mut text = with_arguments(&file.body, rest.trim());
        if text.contains("!`") {
            text.push_str(
                "\n\nWhere this says !`command`, run that command and use what it prints.",
            );
        }
        if let Some(agent) = file.field("agent") {
            text.push_str(&format!(
                "\n\nHave the subagent `{agent}` do it, if there is one."
            ));
        }
        return Some(text);
    }
    let own = BUILT_IN.iter().find(|(own, ..)| *own == name)?;
    Some(with_arguments(own.3.trim(), rest.trim()))
}

/// Puts what was written after the command where its text says, or at the end.
fn with_arguments(text: &str, arguments: &str) -> String {
    let words = words(arguments);
    let mut used = false;
    let mut out = String::with_capacity(text.len() + arguments.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let number = rest.chars().next().and_then(|c| c.to_digit(10));
        let more = rest.chars().nth(1).is_some_and(|c| c.is_ascii_digit());
        if let Some(after) = rest.strip_prefix("ARGUMENTS") {
            out.push_str(arguments);
            (rest, used) = (after, true);
        } else if let Some(number) = number.filter(|number| *number > 0 && !more) {
            let word = words.get(number as usize - 1);
            out.push_str(word.map_or("", String::as_str));
            (rest, used) = (&rest[1..], true);
        } else {
            out.push('$');
        }
    }
    out.push_str(rest);
    if !used && !arguments.is_empty() {
        out.push_str(&format!("\n\n{arguments}"));
    }
    out
}

/// Words separated by spaces; one in quotes can have them inside.
fn words(text: &str) -> Vec<String> {
    let (mut words, mut word) = (Vec::new(), None::<String>);
    let mut quote = None;
    for c in text.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => word.get_or_insert_default().push(c),
            // Only at the start of a word: the one in "don't" is an apostrophe.
            None if word.is_none() && matches!(c, '"' | '\'') => {
                quote = Some(c);
                word = Some(String::new());
            }
            None if c.is_whitespace() => words.extend(word.take()),
            None => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_follows_a_command_goes_where_its_text_says() {
        let text = "Fix $1 in $2, all: $ARGUMENTS. It costs $10 and $x.";
        assert_eq!(
            with_arguments(text, "\"the bug\" a.rs now"),
            "Fix the bug in a.rs, all: \"the bug\" a.rs now. It costs $10 and $x."
        );
        assert_eq!(with_arguments("Run $1$2.", "a"), "Run a.");
        assert_eq!(
            with_arguments("Tidy up.", "only src"),
            "Tidy up.\n\nonly src"
        );
        assert_eq!(with_arguments("Tidy up.", ""), "Tidy up.");
        assert_eq!(words("don't 'a b'"), ["don't", "a b"]);
    }

    #[test]
    fn a_message_becomes_what_its_command_asks_for() {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path();
        let workspace = folder.to_str().unwrap();
        let command = "---\ndescription: Ship it\nargument-hint: <version>\nagent: careful\n---\nShip $1. Now: !`git status`";
        write_custom(folder, ".loors/commands/ship.md", command);
        write_custom(folder, ".loors/commands/plan.md", "never");
        let shipped = expand_command(workspace, "/ship 1.2").unwrap();
        assert!(shipped.starts_with("Ship 1.2. Now: !`git status`"));
        assert!(shipped.contains("run that command") && shipped.contains("`careful`"));
        for other in ["ship it", "/shipping", "/plan x", "/usr/bin is full", "/"] {
            assert!(expand_command(workspace, other).is_none(), "{other}");
        }
        assert!(expand_command(workspace, "/review main")
            .unwrap()
            .contains("main"));

        write_custom(folder, ".loors/commands/review.md", "Ours: $ARGUMENTS");
        assert_eq!(expand_command(workspace, "/review x").unwrap(), "Ours: x");
        let commands = list_commands(workspace);
        let mine = commands.iter().filter(|c| c.source == "project");
        let named: Vec<_> = mine.map(|c| (c.name.as_str(), c.hint.as_str())).collect();
        assert_eq!(named, [("review", ""), ("ship", "<version>")]);
        assert_eq!(commands.iter().filter(|c| c.name == "review").count(), 1);
    }
}
