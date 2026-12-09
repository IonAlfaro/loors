//! The product manual, built into the binary so the Workflow Designer can read it on any install
//! (desktop, CLI or container) without the repository being present. The chapters are the
//! Markdown files under `docs/manual/`.

const TOPICS: &[(&str, &str, &str)] = &[
    (
        "index",
        "Manual index and reading paths",
        include_str!("../../docs/manual/README.md"),
    ),
    (
        "overview",
        "Overview and architecture, data directory, glossary",
        include_str!("../../docs/manual/01-overview.md"),
    ),
    (
        "getting-started",
        "Installing, CLI, shared server, Docker, first workflow",
        include_str!("../../docs/manual/02-getting-started.md"),
    ),
    (
        "agent-mode",
        "Agent Mode, permissions, shell isolation",
        include_str!("../../docs/manual/03-agent-mode.md"),
    ),
    (
        "workflow-studio",
        "Workflow Studio, ports, variables, running, triggers",
        include_str!("../../docs/manual/04-workflow-studio.md"),
    ),
    (
        "node-reference",
        "Every node: ports, settings, trigger settings",
        include_str!("../../docs/manual/05-node-reference.md"),
    ),
    (
        "models",
        "Models, providers, fallback, PII redaction, structured output",
        include_str!("../../docs/manual/06-models-and-providers.md"),
    ),
    (
        "integrations",
        "OAuth connections, MCP, Slack, Telegram, webhooks, e-mail, HTTP, databases",
        include_str!("../../docs/manual/07-integrations.md"),
    ),
    (
        "human-gates",
        "Human gates: forms, four eyes, SLA, approval links, durability",
        include_str!("../../docs/manual/08-human-gates.md"),
    ),
    (
        "operators",
        "Roles, Operator Inbox, publishing workflows, result files",
        include_str!("../../docs/manual/09-operators.md"),
    ),
    (
        "documents",
        "Documents: templates, PDF pages, value checks, external search",
        include_str!("../../docs/manual/10-documents-and-data.md"),
    ),
    (
        "testing-operations",
        "Test and dry-run, run history, resume, budgets, metrics, tracing",
        include_str!("../../docs/manual/11-testing-and-operations.md"),
    ),
    (
        "security",
        "Security and privacy, hardening checklist",
        include_str!("../../docs/manual/12-security-and-privacy.md"),
    ),
    (
        "configuration",
        "Files, folders, environment variables, ports",
        include_str!("../../docs/manual/13-configuration-reference.md"),
    ),
    (
        "troubleshooting",
        "Symptoms, causes and fixes",
        include_str!("../../docs/manual/14-troubleshooting.md"),
    ),
    (
        "feature-map",
        "Every capability: where, how to enable, status, limits",
        include_str!("../../docs/manual/15-feature-map.md"),
    ),
    (
        "headless-enterprise",
        "Long-form headless CLI, RBAC, observability and deployment guide",
        include_str!("../../docs/manual/16-headless-deployment.md"),
    ),
];

/// Longest answer returned for one call, so a tool result never floods a model's context.
const MAX_CHARS: usize = 14_000;

struct Section<'a> {
    heading: &'a str,
    body: String,
}

/// Splits a chapter at its `#` headings (headings inside code fences do not count).
fn sections(text: &str) -> Vec<Section<'_>> {
    let mut out: Vec<Section<'_>> = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        if !fenced && line.starts_with('#') {
            out.push(Section {
                heading: line.trim_start_matches('#').trim(),
                body: String::new(),
            });
        }
        match out.last_mut() {
            Some(section) => {
                section.body.push_str(line);
                section.body.push('\n');
            }
            None => out.push(Section {
                heading: "",
                body: format!("{line}\n"),
            }),
        }
    }
    out
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max).collect();
    format!("{cut}\n… (cut; ask for a narrower `section` to read the rest)")
}

fn find(topic: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    let wanted = topic.trim().to_ascii_lowercase();
    TOPICS.iter().find(|(slug, _, _)| *slug == wanted)
}

/// The catalogue of topics, one line each.
pub fn list() -> String {
    let mut out = String::from("Loors manual topics (call read_manual with `topic`, optionally `section`; or `query` to search):\n");
    for (slug, title, _) in TOPICS {
        out.push_str(&format!("- {slug}: {title}\n"));
    }
    out
}

/// One topic, whole (cut at the limit) or only the sections whose heading contains `section`.
pub fn read(topic: &str, section: Option<&str>) -> String {
    let Some((slug, title, text)) = find(topic) else {
        return format!("There is no manual topic '{topic}'.\n{}", list());
    };
    let Some(wanted) = section.map(str::trim).filter(|s| !s.is_empty()) else {
        let headings: Vec<String> = sections(text)
            .iter()
            .filter(|s| !s.heading.is_empty())
            .map(|s| format!("  - {}", s.heading))
            .collect();
        let body = clip(text, MAX_CHARS);
        return if text.chars().count() > MAX_CHARS {
            format!(
                "# {title} ({slug})\nSections:\n{}\n\n{body}",
                headings.join("\n")
            )
        } else {
            body
        };
    };
    let wanted = wanted.to_ascii_lowercase();
    let hits: Vec<String> = sections(text)
        .into_iter()
        .filter(|s| s.heading.to_ascii_lowercase().contains(&wanted))
        .map(|s| s.body)
        .collect();
    if hits.is_empty() {
        let names: Vec<&str> = sections(text)
            .iter()
            .filter(|s| !s.heading.is_empty())
            .map(|s| s.heading)
            .collect();
        return format!(
            "'{topic}' has no section matching '{wanted}'. Sections: {}",
            names.join("; ")
        );
    }
    clip(&hits.join("\n"), MAX_CHARS)
}

/// The best-matching sections across the whole manual for a free-text question.
pub fn search(query: &str) -> String {
    let words: Vec<String> = query
        .to_ascii_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|w| w.len() >= 3)
        .map(str::to_string)
        .collect();
    if words.is_empty() {
        return "Give at least one word of three letters or more to search for.".into();
    }
    let mut scored: Vec<(usize, &str, String, String)> = Vec::new();
    for (slug, _, text) in TOPICS {
        for section in sections(text) {
            if section.heading.is_empty() {
                continue;
            }
            let heading = section.heading.to_ascii_lowercase();
            let body = section.body.to_ascii_lowercase();
            let score: usize = words
                .iter()
                .map(|w| {
                    5 * heading.matches(w.as_str()).count().min(2)
                        + body.matches(w.as_str()).count().min(6)
                })
                .sum();
            if score > 0 {
                scored.push((score, slug, section.heading.to_string(), section.body));
            }
        }
    }
    scored.sort_by_key(|item| std::cmp::Reverse(item.0));
    if scored.is_empty() {
        return format!("Nothing in the manual matches '{query}'.\n{}", list());
    }
    let mut out = format!(
        "Best matches for '{query}' (read the full section with read_manual topic + section):\n"
    );
    let mut room = MAX_CHARS;
    for (_, slug, heading, body) in scored.into_iter().take(4) {
        let excerpt = clip(body.trim(), 2_200.min(room));
        room = room.saturating_sub(excerpt.chars().count());
        out.push_str(&format!("\n### [{slug}] {heading}\n{excerpt}\n"));
        if room < 400 {
            break;
        }
    }
    out
}

/// Splits a Markdown table row into its cells, keeping `\|` inside a cell.
fn table_cells(row: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut chars = row.trim().trim_start_matches('|').chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'|') {
            current.push('|');
            chars.next();
        } else if c == '|' {
            cells.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(c);
        }
    }
    if !current.trim().is_empty() {
        cells.push(current.trim().to_string());
    }
    cells
}

/// The node kinds named in the first cell of a row, e.g. "`create_excel`, `create_csv`".
fn kinds_in(cell: &str) -> Vec<&str> {
    cell.split('`').skip(1).step_by(2).collect()
}

/// The node-reference rows (key settings and notes) of the given node kinds, taken from chapter
/// 5 so the manual is the only place where the settings are documented. Ports come from the
/// shared workflow contract.
pub fn node_rows(kinds: &[String]) -> String {
    use crate::engine::workflow_contract as contract;
    let Some((_, _, text)) = TOPICS.iter().find(|(slug, _, _)| *slug == "node-reference") else {
        return "The node reference is not available.".to_string();
    };
    let mut out = Vec::new();
    for kind in kinds {
        let kind = kind.trim().trim_matches('`');
        let mut header: Vec<String> = Vec::new();
        let mut found = None;
        for line in text.lines().filter(|l| l.trim_start().starts_with('|')) {
            let cells = table_cells(line);
            if cells
                .first()
                .is_some_and(|c| c.eq_ignore_ascii_case("kind"))
            {
                header = cells;
            } else if cells.first().is_some_and(|c| kinds_in(c).contains(&kind)) {
                found = Some((header.clone(), cells));
                break;
            }
        }
        let ports = |side: &str| format!("[{}]", contract::ports(kind, side).join(", "));
        match found {
            Some((header, cells)) => {
                let mut entry = format!(
                    "- `{kind}`: in {} out {}",
                    ports("inputs"),
                    ports("outputs")
                );
                for (i, cell) in cells.iter().enumerate().skip(1) {
                    let name = header.get(i).map(|h| h.to_lowercase()).unwrap_or_default();
                    if name == "ports" || cell.is_empty() {
                        continue;
                    }
                    entry.push_str(&format!(
                        "
  {name}: {cell}"
                    ));
                }
                out.push(entry);
            }
            None => out.push(format!(
                "- `{kind}`: no entry in the node reference. Known kinds: {}.",
                contract::kinds().join(", ")
            )),
        }
    }
    if out.is_empty() {
        return "Give at least one node kind.".to_string();
    }
    out.push(
        "Longer explanations: read_manual with topic \"node-reference\" and the section named in the notes."
            .to_string(),
    );
    out.join(
        "
",
    )
}

/// Entry point for tool calls: `query` searches, `topic` reads, neither lists.
pub fn answer(topic: Option<&str>, section: Option<&str>, query: Option<&str>) -> String {
    match (
        topic.map(str::trim).filter(|t| !t.is_empty()),
        query.map(str::trim).filter(|q| !q.is_empty()),
    ) {
        (Some(topic), _) => read(topic, section),
        (None, Some(query)) => search(query),
        (None, None) => list(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_topic_is_embedded_and_has_sections() {
        assert!(TOPICS.len() >= 17);
        for (slug, title, text) in TOPICS {
            assert!(text.len() > 400, "{slug} ({title}) looks empty");
            assert!(
                sections(text).iter().any(|s| !s.heading.is_empty()),
                "{slug} has no headings"
            );
        }
    }

    #[test]
    fn every_node_kind_of_the_contract_has_a_reference_row() {
        for kind in crate::engine::workflow_contract::kinds() {
            let rows = node_rows(&[kind.to_string()]);
            assert!(
                !rows.contains("no entry in the node reference"),
                "{kind} is not documented in chapter 5"
            );
        }
    }

    #[test]
    fn headings_inside_code_fences_do_not_split_sections() {
        let parts = sections("# One\ntext\n```\n# not a heading\n```\n## Two\nmore\n");
        let names: Vec<&str> = parts.iter().map(|s| s.heading).collect();
        assert_eq!(names, ["One", "Two"]);
    }

    #[test]
    fn a_question_finds_the_chapter_that_answers_it() {
        let found = search("escalate a gate after two hours working hours");
        assert!(found.contains("[human-gates]"), "{found}");
        let found = search("fill a Word template placeholder");
        assert!(found.contains("[documents]"), "{found}");
        assert!(search("xyzzyplugh").contains("Nothing in the manual"));
    }

    #[test]
    fn reading_by_section_returns_only_that_part_and_unknowns_explain_themselves() {
        let part = read("human-gates", Some("Four eyes"));
        assert!(
            part.contains("fourEyes") && !part.contains("Approval links"),
            "{part}"
        );
        assert!(read("nope", None).contains("no manual topic"));
        assert!(read("security", Some("zzz")).contains("no section matching"));
        assert!(answer(None, None, None).contains("human-gates"));
    }

    #[test]
    fn long_chapters_are_cut_with_a_section_list() {
        let text = read("headless-enterprise", None);
        assert!(
            text.contains("Sections:") && text.contains("cut;"),
            "the long guide must be cut"
        );
        assert!(text.chars().count() < MAX_CHARS + 4_000);
    }
}
