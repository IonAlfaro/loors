/** What the user is writing that has suggestions: a command at the start, or `@` and a file. */
export interface Suggesting {
  kind: "command" | "file";
  query: string;
  /** Where it begins in the text; it ends at the cursor. */
  start: number;
}

export function suggestingAt(text: string, caret: number): Suggesting | null {
  const before = text.slice(0, caret);
  if (/^\/[^\s]*$/.test(before)) return { kind: "command", query: before.slice(1), start: 0 };
  const file = /(?:^|\s)@([^\s@]*)$/.exec(before);
  return file ? { kind: "file", query: file[1], start: caret - file[1].length - 1 } : null;
}

/** The text with the suggestion in place of what was written, and where the cursor goes. */
export function withSuggestion(text: string, caret: number, at: Suggesting, value: string): { text: string; caret: number } {
  const written = `${at.kind === "command" ? "/" : "@"}${value} `;
  return { text: text.slice(0, at.start) + written + text.slice(caret).trimStart(), caret: at.start + written.length };
}

/** Those that begin with what was written come before those that only have it somewhere. */
export function matchingCommands<T extends { name: string }>(commands: T[], query: string): T[] {
  const wanted = query.toLowerCase();
  const place = (command: T) => command.name.toLowerCase().indexOf(wanted);
  return commands.filter((command) => place(command) >= 0).sort((a, b) => Number(place(a) > 0) - Number(place(b) > 0));
}
