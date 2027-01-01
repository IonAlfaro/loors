/** Pieces shared by the inspector's sections: variables, tools and folder fields. */

import { useState } from "react";
import { FolderOpen } from "lucide-react";
import { invoke } from "../../lib/bridge";
import { isResourceKind } from "../../types/graph";
import { useGraphStore } from "../../store/useGraphStore";
import { getNodeTitle, useI18n } from "../../i18n";
import { DataPicker } from "./DataPicker";
import { tr, type Text } from "../../translations/translate.ts";


export const TEMPLATE_VARS = [
  "{{prompt}}",
  "{{rag_context}}",
  "{{stderr}}",
  "{{stdout}}",
  "{{git_diff}}",
  "{{memory}}",
  "{{loop_ledger}}",
  "{{agent_output}}",
  "{{judge_reason}}",
  "{{dispatch_route}}",
  "{{dispatch_reason}}",
  "{{email_from}}",
  "{{email_subject}}",
  "{{email_attachments}}",
  "{{item}}",
  "{{item_index}}",
  "{{iteration}}",
];

export function VarInserter({
  onInsert,
}: {
  onInsert: (token: string) => void;
}) {
  const { locale } = useI18n();
  const nodes = useGraphStore((s) => s.nodes);
  const selectedNodeId = useGraphStore((s) => s.selectedNodeId);
  const upstreamSteps = nodes.filter(
    (n) =>
      n.id !== selectedNodeId &&
      !isResourceKind(n.data.kind) &&
      n.data.kind !== "task_input" &&
      n.data.kind !== "output"
  );

  return (
    <>
    <DataPicker onPick={(name) => onInsert(`{{${name}}}`)} />
    <details className="var-details">
      <summary>{tr(locale, "Insert variable")}</summary>
    <div className="var-bar">
      {TEMPLATE_VARS.map((v) => (
        <button
          key={v}
          type="button"
          className="var-chip"
          title={tr(locale, "Insert {v}", { v })}
          onClick={() => onInsert(v)}
        >
          +{v.replace(/[{}]/g, "")}
        </button>
      ))}
      {upstreamSteps.slice(0, 6).map((n) => {
        const cleanTitle = getNodeTitle(n.data, locale).replace(/\s*\([^)]*\)\s*/g, "").trim();
        const shortLabel =
          cleanTitle.length > 18 ? `${cleanTitle.slice(0, 17).trimEnd()}…` : cleanTitle;
        return (
          <button
            key={n.id}
            type="button"
            className="var-chip var-chip-node"
            title={
              tr(locale, "Insert output from \"{title}\" ({{node:{id}}})", { title: getNodeTitle(n.data, locale), id: n.id })
            }
            onClick={() => onInsert(`{{node:${n.id}}}`)}
          >
            +node:{shortLabel}
          </button>
        );
      })}
    </div>
    </details>
    </>
  );
}

export const TOOL_GROUPS: { title: Text; tools: { id: string; label: string }[] }[] = [
  {
    title: "Code & Files",
    tools: [
      { id: "read_file", label: "read_file" },
      { id: "compare_documents", label: "compare_documents" },
      { id: "edit_file", label: "edit_file" },
      { id: "write_file", label: "write_file" },
      { id: "create_excel", label: "create_excel" },
      { id: "create_csv", label: "create_csv" },
      { id: "create_word", label: "create_word" },
      { id: "create_pdf", label: "create_pdf" },
      { id: "delete_file", label: "delete_file" },
    ],
  },
  {
    title: "Search & Git",
    tools: [
      { id: "list_files", label: "list_files" },
      { id: "find_files", label: "find_files" },
      { id: "grep_search", label: "grep_search" },
      { id: "git_diff", label: "git_diff" },
    ],
  },
  {
    title: "Terminal",
    tools: [{ id: "run_cmd", label: "run_cmd" }, { id: "run_bg_cmd", label: "run_bg_cmd" }],
  },
  {
    title: "Web & Browser",
    tools: [
      { id: "web_search", label: "web_search" },
      { id: "fetch_url", label: "fetch_url" },
      { id: "browser_action", label: "browser_action" },
    ],
  },
  {
    title: "Research notebook",
    tools: [
      { id: "research_record", label: "research_record" },
      { id: "research_recall", label: "research_recall" },
    ],
  },
  {
    title: "Computation",
    tools: [{ id: "python_exec", label: "python_exec" }],
  },
  {
    title: "Security & Reverse Engineering (Ghidra / Binary / Debug)",
    tools: [
      { id: "binary_inspect", label: "binary_inspect" },
      { id: "code_symbols", label: "code_symbols" },
      { id: "git_log", label: "git_log" },
      { id: "debug_crash", label: "debug_crash" },
      { id: "differential_test", label: "differential_test" },
    ],
  },
  {
    title: "Data & Sandbox (SQL / Docker)",
    tools: [
      { id: "sql_query", label: "sql_query" },
      { id: "docker_exec", label: "docker_exec" },
    ],
  },
];

export const MCP_PRESETS: Record<
  string,
  { serverName: string; command: string; args: string; envJson: string; allowedTools: string }
> = {
  "Ghidra (GhidraMCP)": {
    serverName: "ghidra",
    command: "python",
    args: "bridge_mcp_ghidra.py --ghidra-server http://127.0.0.1:8080/",
    envJson: "{}",
    allowedTools: "",
  },
  "Radare2 (r2mcp)": {
    serverName: "r2",
    command: "r2mcp",
    args: "",
    envJson: "{}",
    allowedTools: "",
  },
  "clangd (C++ LSP)": {
    serverName: "clangd",
    command: "uvx",
    args: "mcp-language-server --lsp clangd --workspace .",
    envJson: "{}",
    allowedTools: "",
  },
  Filesystem: {
    serverName: "filesystem",
    command: "npx",
    args: "-y @modelcontextprotocol/server-filesystem .",
    envJson: "{}",
    allowedTools: "",
  },
  GitHub: {
    serverName: "github",
    command: "npx",
    args: "-y @modelcontextprotocol/server-github",
    envJson: '{\n  "GITHUB_PERSONAL_ACCESS_TOKEN": "${GITHUB_TOKEN}"\n}',
    allowedTools: "",
  },
  Jira: {
    serverName: "jira",
    command: "uvx",
    args: "mcp-atlassian",
    envJson:
      '{\n  "JIRA_URL": "${JIRA_URL}",\n  "JIRA_USERNAME": "${JIRA_EMAIL}",\n  "JIRA_API_TOKEN": "${JIRA_TOKEN}"\n}',
    allowedTools: "jira_get_issue, jira_add_comment, jira_search",
  },
};

export function WorkspaceField({
  label,
  value,
  placeholder,
  onChange,
  showPickLabel = false,
}: {
  label: string;
  value: string;
  placeholder?: string;
  onChange: (val: string) => void;
  showPickLabel?: boolean;
}) {
  const { locale } = useI18n();
  const handlePick = async () => {
    try {
      const picked = await invoke<string | null>("pick_folder", {
        initialDir: value && value !== "." ? value : null,
      });
      if (picked) onChange(picked);
    } catch {
      // ignore cancel/error
    }
  };

  return (
    <label className="field">
      <span>{label}</span>
      <div className="u-row-6">
        <input
          type="text"
          className="u-flex-1 u-min-0"
          placeholder={placeholder}
          value={value}
          onChange={(e) => onChange(e.target.value)}
        />
        <button
          type="button"
          className="btn-secondary"
          style={{ padding: "0 8px", flexShrink: 0 }}
          title={tr(locale, "Choose folder…")}
          aria-label={tr(locale, "Choose folder")}
          onClick={handlePick}
        >
          <FolderOpen size={14} />
          {showPickLabel && <span>{tr(locale, "Choose folder")}</span>}
        </button>
      </div>
    </label>
  );
}

export function WorkerTools({ tools, label, onChange }: {
  tools: string[];
  label: string;
  onChange: (tools: string[]) => void;
}) {
  const [draft, setDraft] = useState(() => tools.join(", "));
  return (
    <label className="field">
      <span>{label}</span>
      <textarea rows={3} value={draft} onChange={(event) => {
        setDraft(event.target.value);
        onChange(event.target.value.split(/[,\n]/).map((tool) => tool.trim()).filter(Boolean));
      }} />
    </label>
  );
}

