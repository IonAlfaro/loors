/** Inspector section of the research notebook node. */



import type { InspectorCtx } from "../nodeView";

export function ResearchStateSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
          const op = String(cfg.op ?? "record");
          const kind = String(cfg.kind ?? "claim");
          const field = (key: string, label: string, hint?: string, placeholder?: string) => (
            <label className="field">
              <span>{label}</span>
              <input type="text" placeholder={placeholder} value={String(cfg[key] ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { [key]: e.target.value })} />
              {hint && <small>{hint}</small>}
            </label>
          );
          return (
            <>
              <label className="field">
                <span>{L("Action")}</span>
                <select value={op} onChange={(e) => updateNodeConfig(node.id, { op: e.target.value })}>
                  <option value="record">{L("Record an entry")}</option>
                  <option value="digest">{L("Read a summary")}</option>
                  <option value="open_claims">{L("Read the open claims")}</option>
                  <option value="dead_ends">{L("Read the dead ends")}</option>
                  <option value="report">{L("Write a report (for Word / PDF)")}</option>
                </select>
                <small>{L("What you read lands in {{custom_output}}.")}</small>
              </label>
              {op === "report" && field("title", L("Report title"), L("Use it as the source of a Create Word or Create PDF node."), "Research report")}
              {op === "digest" && field("chars", L("Size limit (characters)"), undefined, "6000")}
              {op === "record" && (
                <>
                  <label className="field">
                    <span>{L("What to record")}</span>
                    <select value={kind} onChange={(e) => updateNodeConfig(node.id, { kind: e.target.value })}>
                      <option value="claim">{L("Claim (hypothesis)")}</option>
                      <option value="evidence">{L("Evidence")}</option>
                      <option value="source">{L("Source##evidence")}</option>
                      <option value="dead_end">{L("Dead end")}</option>
                      <option value="question">{L("Open question")}</option>
                    </select>
                  </label>
                  {field("key", L("Key"),
                    L("Name of the entry. With the same key a repeated run updates it; with no key every run adds a new one."), "c1")}
                  {kind !== "source" && field("text", L("Text"), undefined, "{{agent_output}}")}
                  {(kind === "claim" || kind === "question") && field("status", L("Status (optional)"),
                    kind === "claim" ? L("open, supported or refuted") : L("open or answered"))}
                  {kind === "evidence" && (
                    <>
                      {field("claim", L("Claim it is about"), undefined, "c1")}
                      {field("stance", L("Stance (optional)"), L("supports, refutes or neutral"))}
                      {field("source", L("Source (optional)"))}
                    </>
                  )}
                  {kind === "dead_end" && field("why", L("Why it was dropped"))}
                  {kind === "source" && (
                    <>
                      {field("url", "URL")}
                      {field("path", L("or file in the project"))}
                    </>
                  )}
                </>
              )}
            </>
          );
}
