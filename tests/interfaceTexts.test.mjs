import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import test from "node:test";
import ts from "typescript";

const ATTRIBUTES = new Set(["title", "aria-label", "placeholder", "alt", "label"]);

/** Variables, paths, addresses and commands. */
const CODE = /[{}$@=/_]|\w\.\w|^--|^Ctrl \+|^Alt \w$|:$/;

/** What reads the same in both languages: product names, protocols, units and setting names. */
const SAME_EVERYWHERE = new Set([
  "Loors", "Studio", "Google", "Microsoft 365", "Microsoft Teams", "Slack", "Discord Webhook", "Telegram Bot",
  "PostgreSQL", "SQL Server", "SQLite (", "Oracle (", "NVIDIA", "Windows", "Loors Headless Server",
  "GET", "POST", "PUT", "PATCH", "DELETE", "API", "URL", "MCP", "RAG", "Skill", "SHA-256", "User-Agent", "Webhook URL",
  "Webhook HTTP (JSON POST)", "Bot Token", "INBOX", "Drafts", "(JSON", "npx", "filesystem", "smtp-password", "ms365-mail",
  "GiB", "GiB.", "GiB RAM", "MiB.", "tok", "tokens", "ctx tokens", "Auto", "Auto · 75%",
  "Top-P", "Min-P", "Batch (-b)", "Micro-batch (-ub)", "Flash Attention", "NVIDIA (nvidia-smi)",
  "key", "title", "title, summary, url", "policies", "from", "subject", "text", "body",
  "python:3.12-slim", "print(len(primes))", "Mon-Fri 09:00-18:00",
]);

/** Texts written straight into the markup, which only one language would see. */
function looseTexts(path) {
  const source = ts.createSourceFile(path, readFileSync(path, "utf8"), ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const found = [];
  const add = (text) => {
    const words = text.replace(/\s+/g, " ").trim();
    if (/\p{L}{3}/u.test(words) && !CODE.test(words) && !SAME_EVERYWHERE.has(words)) found.push(`${path}: ${words}`);
  };
  const visit = (node) => {
    if (ts.isJsxText(node)) add(node.text);
    if (ts.isJsxAttribute(node) && ATTRIBUTES.has(node.name.getText()) && node.initializer && ts.isStringLiteral(node.initializer)) add(node.initializer.text);
    ts.forEachChild(node, visit);
  };
  visit(source);
  return found;
}

test("every text on screen goes through the translations", () => {
  const files = readdirSync("src", { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith(".tsx"))
    .map((entry) => `${entry.parentPath}/${entry.name}`.replaceAll("\\", "/"));
  assert.ok(files.length > 50);
  assert.deepEqual(files.flatMap(looseTexts), []);
});
