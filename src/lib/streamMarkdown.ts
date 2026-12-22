/** Pure helpers that let a reply be drawn while it is still being written. */

const FENCE = /^ {0,3}(`{3,}|~{3,})(.*)$/;
const LIST_ITEM = /^ {0,3}(?:[-*+]|\d{1,9}[.)])\s/;

/**
 * Splits a document into top-level blocks, so that while a reply grows only its last block is
 * parsed again. Text that uses references defined elsewhere stays whole, because its blocks
 * need each other.
 */
export function splitMarkdownBlocks(text: string): string[] {
  if (/^ {0,3}\[[^\]]+\]:/m.test(text)) return [text];
  const blocks: string[] = [];
  let current: string[] = [];
  let fence: string | null = null;
  let math = false;
  let blank = false;
  let inList = false;
  for (const line of text.split("\n")) {
    if (fence === null && !math && blank && current.length && line.trim()) {
      const belongs = /^\s/.test(line) || (inList && LIST_ITEM.test(line));
      if (!belongs) {
        blocks.push(current.join("\n"));
        current = [];
      }
    }
    if (!current.some((l) => l.trim())) inList = LIST_ITEM.test(line);
    const mark = FENCE.exec(line.trimStart());
    if (fence !== null) {
      if (mark && mark[1][0] === fence[0] && mark[1].length >= fence.length && !mark[2].trim()) fence = null;
    } else if (mark && !(mark[1][0] === "`" && mark[2].includes("`"))) {
      fence = mark[1];
    } else if ((line.match(/\$\$/g)?.length ?? 0) % 2 === 1) {
      math = !math;
    }
    current.push(line);
    blank = !line.trim();
  }
  if (current.some((l) => l.trim())) blocks.push(current.join("\n"));
  return blocks;
}

/**
 * The last block as it should look half-written: unfinished marks are closed or held back, so
 * asterisks, table pipes and list dashes do not flash as text before they mean something.
 */
export function settlePartialBlock(block: string): string {
  let fence: string | null = null;
  const lines = block.split("\n");
  for (const line of lines) {
    const mark = FENCE.exec(line.trimStart());
    if (!mark) continue;
    if (fence === null) fence = mark[1];
    else if (mark[1][0] === fence[0] && mark[1].length >= fence.length && !mark[2].trim()) fence = null;
  }
  // A fence being closed ("``" of "```") would show as a line of code.
  if (fence !== null) return /^\s*[`~]{1,2}$/.test(lines[lines.length - 1]) ? lines.slice(0, -1).join("\n") : block;

  // A dash or an equals sign under a paragraph would turn it into a heading for an instant.
  if (/^\s*(?:[-*+=]+|\d{1,9}[.)]?|#{1,6}|`{1,2}|~{1,2}|>)\s*$/.test(lines[lines.length - 1])) lines.pop();
  // A table is one only once the row under its header is complete.
  const table = lines.findIndex((l) => /^\s*\|/.test(l));
  if (table >= 0) {
    const cells = (l: string) => l.trim().replace(/^\||\|$/g, "").split("|").length;
    const rule = lines[table + 1];
    const complete = rule !== undefined && /^\s*\|(?:\s*:?-+:?\s*\|)+\s*$/.test(rule) && cells(rule) === cells(lines[table]);
    if (!complete) lines.splice(table);
    else if (lines.length > table + 2 && !/\|\s*$/.test(lines[lines.length - 1])) lines.pop();
  }

  const start = lines.length ? lines.length - 1 : 0;
  let last = lines[start] ?? "";
  last = last.replace(/!?\[([^\]]*)\]\([^)\s]*$/, "$1");
  const ticks = last.match(/`/g)?.length ?? 0;
  if (ticks % 2 === 1) {
    last = last.endsWith("`") ? last.slice(0, -1) : `${last}\``;
  } else {
    const prose = last.replace(/`[^`]*`/g, "");
    if ((prose.match(/\*\*/g)?.length ?? 0) % 2 === 1) {
      last = /\*\*$/.test(last) ? last.slice(0, -2) : `${last.replace(/\s*\*?$/, "")}**`;
    } else if (/(^|\s)\*$/.test(last)) {
      last = last.slice(0, -1);
    } else if (/^[^*]*(?:^|\s)\*[^*\s][^*]*$/.test(prose.replace(/^\s*\*\s/, "").replace(/\*\*.*?\*\*|\*[^*\s][^*]*\*/g, ""))) {
      last = `${last.trimEnd()}*`;
    }
  }
  if (lines.length) lines[start] = last;
  return lines.join("\n");
}

/** How far to reveal `text` this frame: steady when it trickles in, faster the further behind. */
export function nextRevealLength(shown: number, text: string, elapsedMs: number): number {
  const behind = text.length - shown;
  if (behind <= 0) return text.length;
  const perMs = Math.max(0.04, behind / 260);
  let next = Math.min(text.length, shown + Math.max(1, Math.round(perMs * Math.min(elapsedMs, 100))));
  // Never between the two halves of an emoji.
  const code = text.charCodeAt(next - 1);
  if (code >= 0xd800 && code <= 0xdbff && next < text.length) next += 1;
  return next;
}
