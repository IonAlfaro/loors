/** Read-only syntax-highlighted view of a workspace file. */
import { useMemo } from "react";
import { highlightLine, languageFor } from "../AgentDiff";

export function WorkspaceCodeView({ path, content }: { path: string; content: string }) {
  const lines = useMemo(() => {
    const language = languageFor(path);
    return content.split("\n").map((line) => {
      const text = line.replace(/\r$/, "");
      return { text, html: highlightLine(text, language) };
    });
  }, [path, content]);

  return (
    <div className="workspace-code-scroll" role="region" aria-label={path} tabIndex={0}>
      <div className="workspace-code-lines" style={{ "--line-number-width": `${String(lines.length).length + 2}ch` } as React.CSSProperties}>
        {lines.map((line, index) => (
          <div className="workspace-code-line" key={index}>
            <span className="workspace-code-number" aria-hidden="true">{index + 1}</span>
            {line.html !== undefined
              ? <code dangerouslySetInnerHTML={{ __html: line.html }} />
              : <code>{line.text || " "}</code>}
          </div>
        ))}
      </div>
    </div>
  );
}
