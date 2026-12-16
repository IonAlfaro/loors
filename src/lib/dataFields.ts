/** A value inside a step's output that a later step can name as `{{node:<id>.<path>}}`. */
export interface DataField {
  path: string;
  sample: string;
}

const MAX_FIELDS = 60;
const MAX_DEPTH = 4;

/** The fields of a JSON output, read as the engine reads them (a code fence is allowed). */
export function fieldsOf(output: string): DataField[] {
  let text = output.trim();
  if (text.startsWith("```") && text.endsWith("```") && text.length >= 6) {
    text = text.slice(3, -3).replace(/^json/, "");
  }
  let root: unknown;
  try {
    root = JSON.parse(text.trim());
  } catch {
    return [];
  }
  const found: DataField[] = [];
  const walk = (value: unknown, path: string[]) => {
    if (found.length >= MAX_FIELDS) return;
    if (path.length) {
      const shown = value === null ? "" : typeof value === "object" ? JSON.stringify(value) : String(value);
      found.push({ path: path.join("."), sample: shown.length > 40 ? `${shown.slice(0, 39)}…` : shown });
    }
    if (path.length >= MAX_DEPTH || value === null || typeof value !== "object") return;
    // The first element stands for the whole list.
    const entries = Array.isArray(value) ? value.slice(0, 1).map((v, i) => [String(i), v] as const) : Object.entries(value);
    for (const [key, child] of entries) {
      // A dot or a brace in a key cannot be written in a reference.
      if (!/[.{}]/.test(key)) walk(child, [...path, key]);
    }
  };
  walk(root, []);
  return found;
}

/** Every step that can run before this one. */
export function upstreamOf(nodeId: string, edges: { source: string; target: string }[]): Set<string> {
  const seen = new Set<string>();
  const queue = [nodeId];
  while (queue.length) {
    const target = queue.pop();
    for (const edge of edges) {
      if (edge.target === target && !seen.has(edge.source)) {
        seen.add(edge.source);
        queue.push(edge.source);
      }
    }
  }
  seen.delete(nodeId);
  return seen;
}
