//! The kinds of node, and what each one declares about itself.
//!
//! A new node starts as a row of the table below. The rest of the engine matches on `NodeKind`
//! without a catch-all where forgetting a node would matter, so the compiler lists what is left.

use serde::{Deserialize, Serialize};
use std::fmt;

/// What the rest of the engine needs to know about a kind of node.
struct Profile {
    /// Its work reaches outside the run: a test or a rehearsal answers for it instead.
    effects: bool,
    /// It has been reviewed to run under the strict isolation policy.
    isolated: bool,
    /// Someone who may publish, without the full role, may use it on a server.
    publishable: bool,
    output: MainOutput,
}

/// Which variable of the run holds what a node produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainOutput {
    Agent,
    Stdout,
    JudgeReason,
    Email,
    Memory,
    Knowledge,
    HttpResponse,
    DatabaseResult,
    Custom,
    CurrentItem,
    GitDiff,
    /// The node keeps its own result, or has none.
    Own,
}

macro_rules! node_kinds {
    ($($kind:ident $name:literal $effects:literal $isolated:literal $publishable:literal $output:ident)*) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(from = "String", into = "String")]
        pub enum NodeKind {
            $($kind,)*
            /// A kind this version does not have, kept as written so that the workflow can still be
            /// read and saved. Validation refuses to run it.
            Unknown(String),
        }

        impl NodeKind {
            /// Every kind this version knows.
            #[cfg(test)]
            pub const ALL: &'static [NodeKind] = &[$(NodeKind::$kind,)*];

            /// The name it has in a workflow file.
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$kind => $name,)*
                    Self::Unknown(name) => name,
                }
            }

            fn profile(&self) -> Profile {
                match self {
                    $(Self::$kind => Profile {
                        effects: $effects,
                        isolated: $isolated,
                        publishable: $publishable,
                        output: MainOutput::$output,
                    },)*
                    Self::Unknown(_) => Profile {
                        effects: false,
                        isolated: false,
                        publishable: false,
                        output: MainOutput::Own,
                    },
                }
            }
        }

        impl From<&str> for NodeKind {
            fn from(name: &str) -> Self {
                match name {
                    $($name => Self::$kind,)*
                    other => Self::Unknown(other.to_string()),
                }
            }
        }
    };
}

node_kinds! {
//  Kind              Name in the file    Effects Isolated Publishable Output
    TaskInput         "task_input"        false   true     true        Own
    Trigger           "trigger"           false   true     true        Own
    Workspace         "workspace"         false   false    false       Own
    LocalModel        "local_model"       false   true     true        Own
    Skill             "skill"             false   false    false       Own
    McpServer         "mcp_server"        false   false    false       Own
    Agent             "agent"             true    true     false       Agent
    Shell             "shell"             true    true     false       Stdout
    Condition         "condition"         false   true     true        Own
    LoopGuard         "loop_guard"        false   true     true        Own
    GitCheckpoint     "git_checkpoint"    true    false    false       GitDiff
    KnowledgeRag      "knowledge_rag"     false   false    false       Knowledge
    ContextCompactor  "context_compactor" false   false    false       Own
    HumanGate         "human_gate"        true    false    true        Own
    MemoryFile        "memory_file"       true    false    false       Memory
    LlmJudge          "llm_judge"         true    true     true        JudgeReason
    LlmDispatcher     "llm_dispatcher"    true    true     true        Own
    Email             "email"             true    false    true        Email
    HttpRequest       "http_request"      true    false    true        HttpResponse
    Database          "database"          true    false    false       DatabaseResult
    ParallelFanout    "parallel_fanout"   false   false    false       Own
    Swarm             "swarm"             false   false    false       Own
    Subgraph          "subgraph"          false   false    false       Own
    Custom            "custom"            true    false    false       Custom
    Notify            "notify"            true    false    true        Own
    ForEach           "for_each"          false   true     true        CurrentItem
    CreateExcel       "create_excel"      true    false    false       Own
    ExcelRows         "excel_rows"        true    false    false       Own
    CloudFile         "cloud_file"        true    false    false       Own
    CreateCsv         "create_csv"        true    false    false       Own
    CreateWord        "create_word"       true    false    false       Own
    CreatePdf         "create_pdf"        true    false    false       Own
    ReadDocument      "read_document"     false   false    false       Own
    CompareDocuments  "compare_documents" false   false    false       Own
    DataTransform     "data_transform"    false   true     true        Own
    JsonValidator     "json_validator"    false   true     true        Custom
    Verifier          "verifier"          true    false    false       Custom
    ResearchState     "research_state"    false   false    false       Custom
    KnowledgeIngest   "knowledge_ingest"  true    false    false       Custom
    Kernel            "kernel"            true    false    false       Custom
    ParallelMap       "parallel_map"      false   false    false       Custom
    Select            "select"            false   false    false       Own
    Output            "output"            false   true     true        Own
}

impl NodeKind {
    /// Where a run begins: a task or a trigger.
    pub fn is_entry(&self) -> bool {
        self.entry_text().is_some()
    }

    /// The setting of an entry node that holds the text the run starts with.
    pub fn entry_text(&self) -> Option<&'static str> {
        match self {
            Self::TaskInput => Some("prompt"),
            Self::Trigger => Some("payloadTemplate"),
            _ => None,
        }
    }

    pub fn has_effects(&self) -> bool {
        self.profile().effects
    }

    pub fn allowed_in_isolation(&self) -> bool {
        self.profile().isolated
    }

    pub fn publishable(&self) -> bool {
        self.profile().publishable
    }

    pub fn main_output(&self) -> MainOutput {
        self.profile().output
    }
}

impl From<String> for NodeKind {
    fn from(name: String) -> Self {
        name.as_str().into()
    }
}

impl From<NodeKind> for String {
    fn from(kind: NodeKind) -> Self {
        kind.as_str().to_string()
    }
}

impl fmt::Display for NodeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::workflow_contract;
    use std::collections::BTreeSet;

    #[test]
    fn the_kinds_are_those_of_the_contract_shared_with_the_studio() {
        let known: BTreeSet<&str> = NodeKind::ALL.iter().map(NodeKind::as_str).collect();
        let contract: BTreeSet<&str> = workflow_contract::kinds().into_iter().collect();
        assert_eq!(known, contract);
    }

    #[test]
    fn a_kind_is_saved_as_it_was_read_even_an_unknown_one() {
        for kind in NodeKind::ALL {
            assert_eq!(&NodeKind::from(kind.as_str()), kind);
        }
        let unknown: NodeKind = serde_json::from_str("\"from_the_future\"").unwrap();
        assert_eq!(unknown, NodeKind::Unknown("from_the_future".into()));
        assert_eq!(
            serde_json::to_string(&unknown).unwrap(),
            "\"from_the_future\""
        );
        assert!(!unknown.allowed_in_isolation() && !unknown.publishable());
    }
}
