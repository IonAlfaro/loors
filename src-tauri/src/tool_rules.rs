//! What Loors knows about each of its tools: what it does, when it asks and where it is offered.
//!
//! One row per tool. Work modes, permission prompts, the session journal, the calls that may run
//! side by side and the tools shown from the first step all read this table, so a new tool is
//! classified once. Tools of a connected MCP server have no row: they always ask.
//!
//! Which tools a sandbox can hold depends on the operating system and is decided apart, in
//! `tools::isolated_dispatch_allowed`.

use serde_json::{json, Value};

/// What a tool does to the world outside the conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    /// Reads the project's files or its history.
    ReadsProject,
    /// Reads the knowledge index.
    ReadsKnowledge,
    /// Reads the Internet.
    ReadsWeb,
    /// Asks the user something.
    Asks,
    /// Keeps the plan, the task list or the tools at hand. It is no progress on the task itself.
    Organizes,
    /// Writes, edits or deletes one file, which can be undone.
    EditsFile,
    /// Creates an Office document, a PDF or a CSV.
    CreatesDocument,
    /// Anything else: commands, the browser, containers, subagents.
    Acts,
}

/// When a session that asks for permission does so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Approval {
    Never,
    /// Asks, unless the user allowed the tool for the session or lets it work on its own.
    Ask,
    /// Asks like the previous one, but the safety reviewer may answer for the user.
    Reviewed,
    /// Asks every time: "always allow" does not hold for it.
    EveryTime,
}

/// Who may call the tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Offer {
    /// The agent chat and the Agent nodes of a workflow.
    Everywhere,
    /// Only the nodes of a workflow.
    Workflows,
    /// Only the agent chat, which carries it out itself.
    Chat,
}

/// Whether the chat shows the tool's parameters from the first step or once it is asked for.
///
/// Loading one costs an extra step and, on local models, reading the whole prompt again: the ones
/// a coding agent needs on most turns are there from the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    FromStart,
    OnRequest,
}

struct Rule {
    name: &'static str,
    effect: Effect,
    approval: Approval,
    offer: Offer,
    shown: Shown,
}

macro_rules! rules {
    ($($name:literal $effect:ident $approval:ident $offer:ident $shown:ident)*) => {
        &[$(Rule {
            name: $name,
            effect: Effect::$effect,
            approval: Approval::$approval,
            offer: Offer::$offer,
            shown: Shown::$shown,
        }),*]
    };
}

#[rustfmt::skip]
const RULES: &[Rule] = rules! {
    // name                      effect           approval   offer       shown
    "list_files"                 ReadsProject     Never      Everywhere  FromStart
    "find_files"                 ReadsProject     Never      Everywhere  FromStart
    "grep_search"                ReadsProject     Never      Everywhere  FromStart
    "code_symbols"               ReadsProject     Never      Everywhere  OnRequest
    "read_file"                  ReadsProject     Never      Everywhere  FromStart
    "compare_documents"          ReadsProject     Never      Everywhere  OnRequest
    "binary_inspect"             ReadsProject     Never      Everywhere  OnRequest
    "git_diff"                   ReadsProject     Never      Everywhere  FromStart
    "git_log"                    ReadsProject     Never      Everywhere  OnRequest
    "search_knowledge"           ReadsKnowledge   Never      Chat        FromStart
    "knowledge_tree"             ReadsKnowledge   Never      Chat        FromStart
    "web_search"                 ReadsWeb         Never      Everywhere  FromStart
    "fetch_url"                  ReadsWeb         Never      Everywhere  FromStart
    "ask_question"               Asks             Never      Chat        FromStart
    "present_plan"               Organizes        Never      Chat        FromStart
    "update_todo_list"           Organizes        Never      Chat        FromStart
    "enable_tools"               Organizes        Never      Chat        FromStart
    "edit_file"                  EditsFile        Ask        Everywhere  FromStart
    "write_file"                 EditsFile        Ask        Everywhere  FromStart
    "delete_file"                EditsFile        EveryTime  Everywhere  OnRequest
    "create_excel"               CreatesDocument  Ask        Everywhere  OnRequest
    "create_csv"                 CreatesDocument  Ask        Everywhere  OnRequest
    "create_word"                CreatesDocument  Ask        Everywhere  OnRequest
    "create_pdf"                 CreatesDocument  Ask        Everywhere  OnRequest
    "run_cmd"                    Acts             Reviewed   Everywhere  FromStart
    "run_bg_cmd"                 Acts             Reviewed   Chat        OnRequest
    "run_isolated_cmd"           Acts             EveryTime  Chat        OnRequest
    "docker_exec"                Acts             EveryTime  Everywhere  OnRequest
    "debug_crash"                Acts             EveryTime  Everywhere  OnRequest
    "differential_test"          Acts             EveryTime  Everywhere  OnRequest
    "sql_query"                  Acts             EveryTime  Everywhere  OnRequest
    "browser_action"             Acts             EveryTime  Everywhere  FromStart
    "schedule_task"              Acts             EveryTime  Chat        OnRequest
    "cancel_scheduled_task"      Acts             EveryTime  Chat        OnRequest
    "list_scheduled_tasks"       Acts             Never      Chat        OnRequest
    "bg_task_status"             Acts             Never      Chat        OnRequest
    "kill_bg_task"               Acts             EveryTime  Chat        OnRequest
    "generate_image"             Acts             Ask        Chat        OnRequest
    "write_artifact"             Acts             Never      Chat        OnRequest
    "list_artifacts"             Acts             Never      Chat        OnRequest
    "start_worker"                Acts             Never      Chat        OnRequest
    "take_worker_changes"         EditsFile        EveryTime  Chat        OnRequest
    "spawn_subagent"             Acts             Never      Chat        FromStart
    "spawn_parallel_subagents"   Acts             Never      Chat        OnRequest
    "research_record"            Acts             Never      Workflows   OnRequest
    "research_recall"            Acts             Never      Workflows   OnRequest
    "python_exec"                Acts             Never      Workflows   OnRequest
};

fn rule(name: &str) -> Option<&'static Rule> {
    RULES.iter().find(|rule| rule.name == name)
}

/// What the tool does. One without a row may do anything.
pub(crate) fn effect(name: &str) -> Effect {
    rule(name).map_or(Effect::Acts, |rule| rule.effect)
}

/// When the tool asks. One without a row, such as those of an MCP server, asks every time.
pub(crate) fn approval(name: &str) -> Approval {
    rule(name).map_or(Approval::EveryTime, |rule| rule.approval)
}

/// Whether the tool only looks at files, history, knowledge or the Internet.
pub(crate) fn only_reads(name: &str) -> bool {
    matches!(
        effect(name),
        Effect::ReadsProject | Effect::ReadsKnowledge | Effect::ReadsWeb
    )
}

/// Whether the tool only looks at what is on this machine, so several calls may run side by side
/// and the same answer need not be kept twice.
pub(crate) fn only_reads_locally(name: &str) -> bool {
    matches!(effect(name), Effect::ReadsProject | Effect::ReadsKnowledge)
}

/// Whether the chat shows the tool's parameters from the first step.
pub(crate) fn shown_from_start(name: &str) -> bool {
    rule(name).is_some_and(|rule| rule.shown == Shown::FromStart)
}

/// Whether `tools::execute_tool_typed` carries the tool out.
#[cfg(test)]
pub(crate) fn runs_in_tools(name: &str) -> bool {
    rule(name).is_some_and(|rule| rule.offer != Offer::Chat)
}

/// The tools offered both in the agent chat and in the Agent nodes of a workflow.
pub(crate) fn shared_tools() -> impl Iterator<Item = &'static str> {
    RULES
        .iter()
        .filter(|rule| rule.offer == Offer::Everywhere)
        .map(|rule| rule.name)
}

/// A tool as models read it: its name, what it does and the JSON Schema of its arguments.
pub(crate) fn definition(
    name: impl Into<String>,
    description: impl Into<String>,
    parameters: Value,
) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name.into(),
            "description": description.into(),
            "parameters": parameters,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn each_tool_has_one_row_and_what_only_reads_never_asks() {
        let names: BTreeSet<_> = RULES.iter().map(|rule| rule.name).collect();
        assert_eq!(names.len(), RULES.len());
        for rule in RULES.iter().filter(|rule| only_reads(rule.name)) {
            assert_eq!(rule.approval, Approval::Never, "{}", rule.name);
        }
    }

    #[test]
    fn a_tool_without_a_row_acts_and_asks_every_time() {
        assert_eq!(effect("mcp__files__read"), Effect::Acts);
        assert_eq!(approval("mcp__files__read"), Approval::EveryTime);
        assert!(!shown_from_start("mcp__files__read") && !runs_in_tools("mcp__files__read"));
    }

    /// The interface hides "always allow" where it would do nothing, from a list of its own.
    #[test]
    fn the_interface_knows_which_tools_ask_every_time() {
        let source = include_str!("../../src/components/agent/agentHelpers.ts");
        let list = source
            .split_once("ALWAYS_ASK_TOOLS = new Set([")
            .and_then(|(_, rest)| rest.split_once("])"))
            .unwrap()
            .0;
        let shown: BTreeSet<_> = list.split('"').skip(1).step_by(2).collect();
        let asked: BTreeSet<_> = RULES
            .iter()
            .filter(|rule| rule.approval == Approval::EveryTime)
            .map(|rule| rule.name)
            .collect();
        assert_eq!(shown, asked);
    }
}
