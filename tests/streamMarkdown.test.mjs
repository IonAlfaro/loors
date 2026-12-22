import assert from "node:assert/strict";
import { test } from "node:test";
import { nextRevealLength, settlePartialBlock, splitMarkdownBlocks } from "../src/lib/streamMarkdown.ts";

test("blocks split at blank lines but keep fences, lists and maths whole", () => {
  const text = "# T\n\npara\nmore\n\n- a\n\n- b\n\n  inner\n\n```py\nx = 1\n\ny = 2\n```\n\n$$\na\n\nb\n$$\n\nend";
  const blocks = splitMarkdownBlocks(text);
  assert.deepEqual(blocks.map((b) => b.trim()), ["# T", "para\nmore", "- a\n\n- b\n\n  inner", "```py\nx = 1\n\ny = 2\n```", "$$\na\n\nb\n$$", "end"]);
  assert.equal(blocks.join("\n"), text);
});

test("text with references defined elsewhere stays whole", () => {
  assert.equal(splitMarkdownBlocks("see [a]\n\nb\n\n[a]: https://x.example").length, 1);
});

test("earlier blocks never change while the text grows", () => {
  const text = "Intro\n\n1. one\n2. two\n\n```ts\nconst a = 1;\n\nconst b = 2;\n```\n\n| a | b |\n| - | - |\n| 1 | 2 |\n\nDone.";
  let before = [];
  for (let n = 1; n <= text.length; n++) {
    const blocks = splitMarkdownBlocks(text.slice(0, n));
    for (let i = 0; i < before.length - 1; i++) assert.equal(blocks[i], before[i], `at ${n}`);
    before = blocks;
  }
});

test("half-written marks do not flash as text", () => {
  assert.equal(settlePartialBlock("a **bol"), "a **bol**");
  assert.equal(settlePartialBlock("a **"), "a ");
  assert.equal(settlePartialBlock("an *ital"), "an *ital*");
  assert.equal(settlePartialBlock("an *it* and **b** end"), "an *it* and **b** end");
  assert.equal(settlePartialBlock("* item 2 * 3"), "* item 2 * 3");
  assert.equal(settlePartialBlock("a **bold*"), "a **bold**");
  assert.equal(settlePartialBlock("use `cod"), "use `cod`");
  assert.equal(settlePartialBlock("`a ** b` ok"), "`a ** b` ok");
  assert.equal(settlePartialBlock("see [docs](https://exa"), "see docs");
  assert.equal(settlePartialBlock("para\n-"), "para");
  assert.equal(settlePartialBlock("| a | b |\n| -"), "");
  assert.equal(settlePartialBlock("| a | b |\n| - | - |\n| 1"), "| a | b |\n| - | - |");
  assert.equal(settlePartialBlock("```ts\na ** b\n``"), "```ts\na ** b");
  assert.equal(settlePartialBlock("```ts\n| a"), "```ts\n| a");
});

test("the reveal always advances, catches up and never cuts an emoji", () => {
  const text = "hola 👩‍💻 " + "x".repeat(2000) + "🎉";
  let shown = 0, frames = 0;
  while (shown < text.length) {
    const next = nextRevealLength(shown, text, 16);
    assert.ok(next > shown);
    const code = text.charCodeAt(next - 1);
    assert.ok(next === text.length || !(code >= 0xd800 && code <= 0xdbff));
    shown = next;
    assert.ok(++frames < 400);
  }
});
