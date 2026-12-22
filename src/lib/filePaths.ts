/** Files the side panel can show as text. A dotted word in code is only a path with one of these. */
const TEXT_FILE = /\.(?:[cm]?[jt]sx?|json[c5l]?|md|mdx|txt|rs|py|go|java|kts?|swift|rb|php|cs|c|cc|cpp|h|hpp|css|scss|less|html?|vue|svelte|xml|ya?ml|toml|ini|cfg|conf|env|sh|bash|zsh|fish|ps1|bat|sql|graphql|proto|lua|dart|ex|exs|csv|log|lock|gradle)$/i;
const BINARY_FILE = /\.(?:png|jpe?g|gif|webp|bmp|ico|pdf|docx?|xlsx?|pptx?|od[tsp]|epub|zip|gz|tar|7z|mp[34]|wav|woff2?|ttf|otf|exe|dll|so|dylib|gguf|sqlite|db)$/i;

const slashes = (path: string) => path.replace(/\\/g, "/");

/** `path` as seen from the project, or null when it is not inside it. */
export function projectPath(path: string, workspace: string): string | null {
  if (!workspace || workspace === ".") return null;
  let rel = slashes(path.trim());
  const root = slashes(workspace).replace(/\/+$/, "") + "/";
  const windows = /^[a-z]:\//i.test(root);
  if (windows ? rel.toLowerCase().startsWith(root.toLowerCase()) : rel.startsWith(root)) rel = rel.slice(root.length);
  rel = rel.replace(/^(?:\.\/)+/, "");
  if (!rel || /^(?:\/|~|[a-z]:)/i.test(rel) || rel.split("/").includes("..") || rel.endsWith("/")) return null;
  return rel;
}

/** The file a tool worked on, when the side panel can show it. */
export function viewablePath(path: string, workspace: string): string | null {
  return BINARY_FILE.test(path) ? null : projectPath(path, workspace);
}

/** The file that a piece of inline code names ("src/a.ts", "src/a.ts:12"), or null when it names none. */
export function mentionedPath(code: string, workspace: string): string | null {
  const path = code.trim().replace(/:\d+(?:[:-]\d+)?$/, "");
  if (path.length > 260 || /[\s"'`<>|*?(){}$=,;]/.test(path) || /^[a-z][\w+.-]+:\/\//i.test(path) || !TEXT_FILE.test(path)) return null;
  return projectPath(path, workspace);
}
