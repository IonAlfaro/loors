import { expect, test, type Page } from "@playwright/test";

// The browser's own fake microphone, so the real recorder runs; only the backend is stood in for.
test.use({
  permissions: ["microphone"],
  launchOptions: { args: ["--use-fake-ui-for-media-stream", "--use-fake-device-for-media-stream"] },
});

const now = Date.now();
const session = {
  id: "s1", title: "Dictation", workspace: "C:/project", modelPath: "", permissionMode: "ask", useRag: false,
  enabledSkills: [], pinnedFiles: [], allowedSessionTools: [], messages: [], revision: 1, updatedAt: now,
};

/** Answers what dictation and one conversation need, and keeps the recordings that arrive. */
async function standInBackend(page: Page) {
  const recordings: Buffer[] = [];
  const answers: Record<string, unknown> = {
    list_agent_sessions: [["s1", "Dictation"], ["s2", "Other"]].map(([id, title]) => (
      { id, title, workspace: "C:/project", updatedAt: now, messageCount: 0, permissionMode: "ask" })),
    load_agent_session: session,
    speech_status: { runtimeInstalled: true, modelInstalled: true, repoId: "org/speech", revision: "abc", files: [] },
    transcribe_audio: "add a test",
  };
  await page.route("**/api/rpc/*", async (route) => {
    const command = route.request().url().split("/").pop() ?? "";
    if (command === "transcribe_audio") recordings.push(Buffer.from(route.request().postDataJSON().audioBase64, "base64"));
    if (command === "load_agent_session") {
      const { id } = route.request().postDataJSON();
      await route.fulfill({ json: { ok: true, data: { ...session, id, title: id === "s1" ? "Dictation" : "Other" } } });
      return;
    }
    if (command in answers) await route.fulfill({ json: { ok: true, data: answers[command] } });
    else await route.fulfill({ status: 500, json: { ok: false, error: "no backend" } });
  });
  await page.goto("/");
  const welcome = page.locator(".modal-backdrop", { hasText: "Welcome to Loors" });
  await welcome.waitFor({ state: "visible", timeout: 4000 }).catch(() => undefined);
  if (await welcome.isVisible()) await welcome.getByRole("button").first().click();
  return recordings;
}

async function dictate(page: Page) {
  await page.getByRole("button", { name: "Dictate" }).click();
  await expect(page.getByRole("timer")).toHaveText("0:02", { timeout: 15_000 });
  await page.getByRole("button", { name: "Stop and write it down" }).click();
}

function expectSpeechWav(recordings: Buffer[]) {
  expect(recordings).toHaveLength(1);
  const [wav] = recordings;
  expect(wav.toString("latin1", 0, 4)).toBe("RIFF");
  expect(wav.readUInt32LE(24)).toBe(16000);
  // Two seconds or so of 16-bit mono.
  expect(wav.length).toBeGreaterThan(16000 * 2 * 1.5);
}

test("what is dictated in Agent Mode lands in the message, unsent", async ({ page }) => {
  const recordings = await standInBackend(page);
  await page.getByText("Dictation", { exact: true }).first().click();
  const box = page.getByPlaceholder("Describe the task…");
  await expect(page.getByRole("textbox", { name: "Conversation title" })).toHaveValue("Dictation");
  await box.fill("Please");
  await dictate(page);
  await expect(box).toHaveValue("Please add a test");
  expectSpeechWav(recordings);
});

test("what is dictated to the Workflow Designer lands in the message, unsent", async ({ page }) => {
  const recordings = await standInBackend(page);
  await page.getByRole("navigation").getByRole("button", { name: "New workflow" }).click();
  const dialog = page.getByRole("dialog", { name: "New workflow" });
  await dialog.getByText("Basic workflow").click();
  const box = page.getByPlaceholder("Describe the workflow…");
  await page.getByRole("tab", { name: "Workflow Designer" }).click();
  await dictate(page);
  await expect(box).toHaveValue("add a test");
  expectSpeechWav(recordings);
});

test("switching conversation while recording leaves the text in the first one", async ({ page }) => {
  await standInBackend(page);
  await page.getByText("Dictation", { exact: true }).first().click();
  const box = page.getByPlaceholder("Describe the task…");
  await page.getByRole("button", { name: "Dictate" }).click();
  await expect(page.getByRole("timer")).toHaveText("0:01", { timeout: 15_000 });
  await page.getByText("Other", { exact: true }).first().click();
  await expect(page.getByRole("textbox", { name: "Conversation title" })).toHaveValue("Other");
  await page.getByRole("button", { name: "Stop and write it down" }).click();
  await expect(page.getByRole("button", { name: "Dictate" })).toBeVisible();
  await expect(box).toHaveValue("");
  await page.getByText("Dictation", { exact: true }).first().click();
  await expect(box).toHaveValue("add a test");
});
