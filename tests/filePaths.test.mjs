import assert from "node:assert/strict";
import test from "node:test";
import { mentionedPath, projectPath, viewablePath } from "../src/lib/filePaths.ts";

test("inline code is a file only when it reads like one inside the project", () => {
  const ws = "/home/me/app";
  const cases = { "src/a.ts": "src/a.ts", "src/a.ts:12": "src/a.ts", "./package.json": "package.json", "/home/me/app/src/b.rs:3-9": "src/b.rs" };
  for (const [code, path] of Object.entries(cases)) assert.equal(mentionedPath(code, ws), path, code);
  for (const code of ["array.map", "npm test a.ts", "../other/a.ts", "/etc/hosts.conf", "https://x.dev/a.js", "*.ts", "src/", "logo.png", "foo()"]) assert.equal(mentionedPath(code, ws), null, code);
  assert.equal(mentionedPath("src/a.ts", "."), null);
});

test("paths are taken from the project, also on Windows", () => {
  assert.equal(projectPath("c:\\Code\\App\\src\\a.ts", "C:\\Code\\App"), "src/a.ts");
  assert.equal(projectPath("D:\\x.ts", "C:\\Code\\App"), null);
  assert.equal(projectPath("/home/me/app2/a.ts", "/home/me/app"), null);
  assert.equal(viewablePath("Makefile", "/p"), "Makefile");
  assert.equal(viewablePath("logo.png", "/p"), null);
});
