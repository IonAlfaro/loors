//! Agents: instructions for a subagent that is good at one thing.

use super::*;

/// Names of tools that change things, here and in the other programs that use these files.
const WRITING: [&str; 7] = [
    "edit",
    "write",
    "bash",
    "patch",
    "edit_file",
    "write_file",
    "run_cmd",
];

pub(in super::super) struct CustomAgent {
    pub(in super::super) name: String,
    pub(in super::super) description: String,
    pub(in super::super) instructions: String,
    /// A model of Loors; the names other programs use mean nothing here.
    pub(in super::super) model: Option<String>,
    /// It may only read, because its file gives it no tool that writes.
    pub(in super::super) read_only: bool,
}

impl CustomAgent {
    fn of(file: CustomFile) -> Self {
        let model = file.field("model").map(str::to_owned);
        Self {
            description: file.description(),
            model: model.filter(|model| {
                crate::inference::cloud::is_cloud_model(model) || Path::new(model).is_file()
            }),
            read_only: file.field("tools").is_some_and(|tools| !can_write(tools)),
            name: file.name,
            instructions: file.body,
        }
    }
}

/// Whether a list of tools (`Read, Edit`, `- edit` or `edit: true`) has one that writes.
fn can_write(tools: &str) -> bool {
    let lists_what_is_off = tools.lines().any(|line| line.ends_with(": false"));
    let on = |tool: &str| {
        let mut entries = tools.split(['\n', ',', '[', ']']);
        entries.find_map(|entry| {
            let (name, on) = entry.split_once(':').unwrap_or((entry, "true"));
            let name = name.trim_matches([' ', '-', '"', '\'']);
            let name = name.split('(').next().unwrap_or_default();
            name.eq_ignore_ascii_case(tool)
                .then_some(on.trim() != "false")
        })
    };
    tools.trim() == "*"
        || WRITING
            .iter()
            .any(|tool| on(tool).unwrap_or(lists_what_is_off))
}

fn agents(workspace: &str) -> Vec<CustomAgent> {
    let files = find(workspace, "agents").into_iter();
    files.map(CustomAgent::of).collect()
}

pub(in super::super) fn find_agent(workspace: &str, name: &str) -> Result<CustomAgent, String> {
    let name = name.trim().trim_start_matches('@');
    let mut names = Vec::new();
    for agent in agents(workspace) {
        if agent.name.eq_ignore_ascii_case(name) {
            return Ok(agent);
        }
        names.push(agent.name);
    }
    Err(if names.is_empty() {
        format!("There is no agent \"{name}\": this project has none. Leave out `agent`.")
    } else {
        format!(
            "There is no agent \"{name}\". There are: {}.",
            names.join(", ")
        )
    })
}

/// Tells the model which agents there are.
pub(in super::super) fn append_agents(system_prompt: &mut String, workspace: &str) {
    let agents = agents(workspace);
    if agents.is_empty() {
        return;
    }
    system_prompt.push_str("\n\n## AGENTS OF THE PROJECT\nSubagents with instructions of their own. To use one, give its name as `agent` to spawn_subagent or spawn_parallel_subagents. Use one when its description fits the work or when the user names it, also as @name.");
    for agent in agents.iter().take(30) {
        let description = agent.description.replace('\n', " ");
        system_prompt.push_str(&format!("\n- `{}`: {description}", agent.name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_can_write_unless_its_tools_say_otherwise() {
        for tools in [
            "Read, Edit",
            "*",
            "\n- read\n- bash",
            "write: false\nread: true",
            "[\"Bash(git *)\"]",
        ] {
            assert!(can_write(tools), "{tools}");
        }
        let off = "\nedit: false\nwrite: false\nbash: false\npatch: false\nedit_file: false\nwrite_file: false\nrun_cmd: false";
        for tools in ["Read, Grep", "read_file", "\n- WebFetch", off] {
            assert!(!can_write(tools), "{tools}");
        }
    }

    #[test]
    fn the_agents_of_the_project_are_offered_by_name() {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path();
        let workspace = folder.to_str().unwrap();
        let mut prompt = String::new();
        append_agents(&mut prompt, workspace);
        assert!(!prompt.contains("AGENTS OF"));
        assert!(find_agent(workspace, "x")
            .err()
            .unwrap()
            .contains("has none"));

        let text =
            "---\ndescription: Looks for leaks\ntools: Read, Grep\nmodel: sonnet\n---\nBe strict.";
        write_custom(folder, ".claude/agents/security.md", text);
        append_agents(&mut prompt, workspace);
        assert!(prompt.contains("- `security`: Looks for leaks"));
        let agent = find_agent(workspace, "@Security").unwrap();
        assert!(agent.read_only && agent.model.is_none());
        assert_eq!(agent.instructions, "Be strict.");
        assert!(find_agent(workspace, "x")
            .err()
            .unwrap()
            .contains("security"));
    }
}
