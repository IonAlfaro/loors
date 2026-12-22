import ReactMarkdown, { type Components } from "react-markdown";
import rehypeHighlight from "rehype-highlight";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import "katex/dist/katex.min.css";
import { memo, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Check, Copy } from "lucide-react";
import { useI18n } from "../i18n";
import { mentionedPath } from "../lib/filePaths";
import { useFileOpener } from "./agent/fileOpener";
import { settlePartialBlock, splitMarkdownBlocks } from "../lib/streamMarkdown";

let diagramSequence = 0;
function MermaidDiagram({ source }: { source: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let active = true;
    ref.current?.replaceChildren();
    setFailed(false);
    const timer = setTimeout(() => {
      void import("mermaid").then(({ default: mermaid }) => {
        if (!active) return null;
        mermaid.initialize({ startOnLoad: false, securityLevel: "strict", theme: "neutral", suppressErrorRendering: true });
        return mermaid.render("loors-diagram-" + (++diagramSequence), source);
      }).then((result) => {
        if (!result) return;
        const { svg } = result;
        if (!active || !ref.current) return;
        const img = document.createElement("img");
        img.alt = "Mermaid diagram";
        img.style.maxWidth = "100%";
        img.src = "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);
        ref.current.replaceChildren(img);
        setFailed(false);
      }).catch(() => { if (active) { ref.current?.replaceChildren(); setFailed(true); } });
    }, 350);
    return () => { active = false; clearTimeout(timer); };
  }, [source]);
  return <div style={{ overflowX: "auto", padding: 8 }}><div ref={ref} />{failed && <pre className="md-code-pre">{source}</pre>}</div>;
}

function CodeBlock({ lang, code, highlighted }: { lang: string; code: string; highlighted?: ReactNode }) {
  const [copied, setCopied] = useState(false);
  const [wrap, setWrap] = useState(false);
  const { locale } = useI18n();
  return (
    <div className="md-code-wrap">
      <div className="md-code-head">
        <span className="md-code-lang">{lang || "code"}</span>
        <div className="u-row-6 u-items-center">
          <button type="button" className="md-code-copy" aria-pressed={wrap} onClick={() => setWrap((value) => !value)}>
            {locale === "es" ? "Ajustar líneas" : "Wrap lines"}
          </button>
          <button type="button" className="md-code-copy" onClick={async () => {
            try {
              await navigator.clipboard.writeText(code);
              setCopied(true);
              setTimeout(() => setCopied(false), 1400);
            } catch { setCopied(false); }
          }}>
            {copied ? <Check size={12} /> : <Copy size={12} />}
            <span>{copied ? (locale === "es" ? "Copiado" : "Copied") : (locale === "es" ? "Copiar" : "Copy")}</span>
          </button>
        </div>
      </div>
      {lang.toLowerCase() === "mermaid" && <MermaidDiagram source={code} />}
      <pre className="md-code-pre" style={wrap ? { whiteSpace: "pre-wrap", overflowWrap: "anywhere" } : undefined}>
        <code>{highlighted ?? code}</code>
      </pre>
    </div>
  );
}

/** Inline code; when it names a file of the project, a click opens it. */
function InlineCode({ value, children }: { value: string; children: ReactNode }) {
  const opener = useFileOpener();
  const { locale } = useI18n();
  const file = opener && mentionedPath(value, opener.workspace);
  if (!file) return <code className="md-inline-code">{children}</code>;
  return (
    <button type="button" className="md-file-link" title={locale === "es" ? `Abrir ${file}` : `Open ${file}`} onClick={() => opener.open(file)}>
      <code className="md-inline-code">{children}</code>
    </button>
  );
}

const markdownComponents: Components = {
  pre: ({ children }) => <>{children}</>,
  code: ({ className, children, node }) => {
    const match = /language-([^ ]+)/.exec(className || "");
    const plain = (value: unknown): string => {
      if (!value || typeof value !== "object") return "";
      const current = value as { value?: string; children?: unknown[] };
      return current.value ?? (current.children ?? []).map(plain).join("");
    };
    const value = node ? plain(node) : String(children);
    return match || value.endsWith("\n")
      ? <CodeBlock lang={match?.[1] || ""} code={value.replace(/\n$/, "")} highlighted={children} />
      : <InlineCode value={value}>{children}</InlineCode>;
  },
  table: ({ children }) => <div className="md-table-wrap"><table className="md-table">{children}</table></div>,
  a: ({ href, children }) => <a className="md-link" href={href} target="_blank" rel="noreferrer noopener">{children}</a>,
  img: ({ alt }) => <span>{alt || "[image]"}</span>,
  p: ({ children }) => <p className="md-p">{children}</p>,
};

const Block = memo(function Block({ text }: { text: string }) {
  return <ReactMarkdown remarkPlugins={[remarkGfm, remarkMath]} rehypePlugins={[rehypeKatex, rehypeHighlight]} components={markdownComponents}>{text}</ReactMarkdown>;
});

/** `partial`: the text is still being written, so its last block may be cut anywhere. */
export default function ChatMarkdown({ text, partial = false }: { text: string; partial?: boolean }) {
  const blocks = useMemo(() => splitMarkdownBlocks(text), [text]);
  return <>{blocks.map((block, i) => (
    <Block key={i} text={partial && i === blocks.length - 1 ? settlePartialBlock(block) : block} />
  ))}</>;
}
