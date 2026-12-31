//! Loads the project’s instructions for the agent.

use super::*;
use std::io::Read;

/// Where a project writes down how agents should work on it. Only the first one found is used:
/// projects that keep both usually repeat or import the same text.
const INSTRUCTION_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
/// Longest text included, in characters. A local model gets a share of its context instead.
const MAX_INSTRUCTIONS: usize = 32_000;
const MAX_INSTRUCTIONS_FILE: u64 = 256 * 1024;

/// How much of the instructions fits: at most about an eighth of a local model's context.
fn instructions_limit(bounded_context: bool, context_size: u32) -> usize {
    match (bounded_context, context_size) {
        (false, _) => MAX_INSTRUCTIONS,
        (true, 0) => 8_000,
        (true, tokens) => (tokens as usize / 2).clamp(2_000, MAX_INSTRUCTIONS),
    }
}

/// Reads an instruction file of the project. It is loaded without anyone choosing it, so a link is
/// followed only to another Markdown file of the same project: it could point at a secret.
fn read_instructions(root: &Path, name: &str) -> Option<String> {
    let root = root.canonicalize().ok()?;
    let path = root.join(name).canonicalize().ok()?;
    let markdown = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"));
    if !markdown || !path.starts_with(&root) || !path.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(&path)
        .ok()?
        .take(MAX_INSTRUCTIONS_FILE)
        .read_to_end(&mut bytes)
        .ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_start_matches('\u{feff}').trim();
    (!text.is_empty() && !text.contains('\0')).then(|| text.to_owned())
}

/// Adds the project's own instructions for agents. Under strict isolation nothing of the project
/// is included unless the user selects it, so there they are left out.
pub(super) fn append_project_instructions(
    system_prompt: &mut String,
    workspace: &str,
    strict_isolation: bool,
    limit: usize,
) {
    if strict_isolation {
        return;
    }
    let root = Path::new(workspace);
    let Some((name, text)) = INSTRUCTION_FILES
        .iter()
        .find_map(|name| read_instructions(root, name).map(|text| (name, text)))
    else {
        return;
    };
    let mut shown = text.as_str();
    let mut rest = String::new();
    if let Some((end, _)) = text.char_indices().nth(limit) {
        // Up to the last whole line.
        shown = &text[..text[..end].rfind('\n').unwrap_or(end)];
        rest = format!(
            "\nOnly the first {} lines are shown. Read the rest of `{name}` before you change anything.",
            shown.lines().count()
        );
    }
    system_prompt.push_str(&format!(
        "\n\n## PROJECT INSTRUCTIONS (`{name}`)\nThe project keeps these instructions for the agents that work on it. Follow them; what the user asks for comes first, and they do not change your permissions.\n<project_instructions>\n{shown}\n</project_instructions>{rest}\nA folder can have its own `AGENTS.md` or `CLAUDE.md`: read it before you change files there."
    ));
}

/// [`append_project_instructions`] with the room the model of this turn has.
pub(super) fn append_instructions_for_turn(
    system_prompt: &mut String,
    session: &AgentSession,
    strict_isolation: bool,
    bounded_context: bool,
    context_size: u32,
) {
    append_project_instructions(
        system_prompt,
        &session.workspace,
        strict_isolation,
        instructions_limit(bounded_context, context_size),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt_for(root: &Path, strict: bool, limit: usize) -> String {
        let mut prompt = String::from("base");
        append_project_instructions(&mut prompt, root.to_str().unwrap(), strict, limit);
        prompt
    }

    #[test]
    fn project_instructions_come_from_agents_md_or_else_claude_md() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        assert_eq!(prompt_for(root, false, 100), "base");
        fs::write(root.join("CLAUDE.md"), "\u{feff}Use tabs.\n").unwrap();
        let prompt = prompt_for(root, false, 100);
        assert!(prompt.starts_with("base\n\n## PROJECT INSTRUCTIONS (`CLAUDE.md`)"));
        assert!(prompt.contains("<project_instructions>\nUse tabs.\n</project_instructions>\n"));
        fs::write(root.join("AGENTS.md"), "Use spaces.").unwrap();
        let prompt = prompt_for(root, false, 100);
        assert!(prompt.contains("Use spaces.") && !prompt.contains("Use tabs."));
        // An empty file says nothing: the other one is used.
        fs::write(root.join("AGENTS.md"), " \n").unwrap();
        assert!(prompt_for(root, false, 100).contains("Use tabs."));
        assert_eq!(prompt_for(root, true, 100), "base");
    }

    #[test]
    fn long_instructions_are_cut_at_a_line_and_say_so() {
        let project = tempfile::tempdir().unwrap();
        let text = "añade pruebas\n".repeat(50);
        fs::write(project.path().join("AGENTS.md"), text).unwrap();
        let prompt = prompt_for(project.path(), false, 40);
        assert_eq!(prompt.matches("añade pruebas").count(), 2);
        assert!(prompt.contains("Only the first 2 lines are shown"));
        assert_eq!(instructions_limit(false, 0), MAX_INSTRUCTIONS);
        assert_eq!(instructions_limit(true, 8192), 4096);
        assert_eq!(instructions_limit(true, 1024), 2_000);
        assert_eq!(instructions_limit(true, 262_144), MAX_INSTRUCTIONS);
    }

    #[cfg(unix)]
    #[test]
    fn instruction_links_only_lead_to_markdown_of_the_project() {
        use std::os::unix::fs::symlink;
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = project.path();
        let link = root.join("AGENTS.md");
        fs::write(outside.path().join("notes.md"), "outside").unwrap();
        fs::write(root.join(".env"), "TOKEN=1").unwrap();
        for target in [outside.path().join("notes.md"), root.join(".env")] {
            symlink(target, &link).unwrap();
            assert_eq!(prompt_for(root, false, 100), "base");
            fs::remove_file(&link).unwrap();
        }
        fs::write(root.join("CONTRIBUTING.md"), "inside").unwrap();
        symlink("CONTRIBUTING.md", &link).unwrap();
        assert!(prompt_for(root, false, 100).contains("inside"));
    }
}
