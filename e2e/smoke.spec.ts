import { expect, test, type Page } from "@playwright/test";

/** Uncaught errors in the page; failed backend requests are expected without a backend. */
function collectPageErrors(page: Page) {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  return errors;
}

/** A fresh profile shows the "Welcome to Loors" setup card; close it so it does not cover the app. */
async function openApp(page: Page) {
  await page.goto("/");
  const welcome = page.locator(".modal-backdrop", { hasText: "Welcome to Loors" });
  await welcome.waitFor({ state: "visible", timeout: 5000 }).catch(() => undefined);
  if (await welcome.isVisible()) {
    await welcome.getByRole("button").first().click();
    await expect(welcome).toBeHidden();
  }
}

/** A fresh profile opens the "New workflow" dialog on first entry to Studio; dismiss it. */
async function openStudio(page: Page) {
  await page.getByRole("tab", { name: "Workflows" }).click();
  const newWorkflow = page.getByRole("dialog", { name: "New workflow" });
  if (await newWorkflow.isVisible().catch(() => false)) await page.keyboard.press("Escape");
  await expect(newWorkflow).toBeHidden();
}

/** Only Essentials is open in a fresh palette. */
async function openResearchNodes(page: Page) {
  await page.getByRole("button", { name: /^Research & Computation/ }).click();
}

test("the app opens on Agent Mode and switches to Workflow Studio", async ({ page }) => {
  const errors = collectPageErrors(page);
  await openApp(page);
  await expect(page.getByRole("tab", { name: "Agent" })).toBeVisible();
  await openStudio(page);
  await expect(page.getByPlaceholder("Search node…")).toBeVisible();
  await page.getByRole("tab", { name: "Agent" }).click();
  await expect(page.getByText("What are we working on?")).toBeVisible();
  expect(errors).toEqual([]);
});

test("the palette adds nodes to the canvas, including the research nodes", async ({ page }) => {
  const errors = collectPageErrors(page);
  await openApp(page);
  await openStudio(page);
  await openResearchNodes(page);
  for (const label of ["Knowledge Ingest", "Python Kernel", "Verifier"]) {
    await page.getByRole("button", { name: new RegExp(`^${label}`) }).first().click();
    await expect(page.locator(".react-flow__node", { hasText: label }).first()).toBeVisible();
  }
  expect(errors).toEqual([]);
});

test("Settings and Local models open and close", async ({ page }) => {
  const errors = collectPageErrors(page);
  await openApp(page);
  await page.getByRole("navigation", { name: "Main navigation" }).getByRole("button", { name: "Settings" }).click();
  await expect(page.getByRole("heading", { name: "General & Language" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("heading", { name: "General & Language" })).toBeHidden();
  await expect(page.locator(".modal-backdrop")).toHaveCount(0);
  await page.getByRole("navigation", { name: "Main navigation" }).getByRole("button", { name: "Settings" }).click();
  await page.getByRole("tab", { name: "Local models" }).click();
  await expect(page.getByRole("heading", { name: "Local models" })).toBeVisible();
  await page.keyboard.press("Escape");
  expect(errors).toEqual([]);
});

test("the Spanish interface can be selected in Settings", async ({ page }) => {
  await openApp(page);
  await page.getByRole("navigation", { name: "Main navigation" }).getByRole("button", { name: "Settings" }).click();
  await page.getByRole("button", { name: "Español" }).click();
  await expect(page.getByText("Idioma de la interfaz")).toBeVisible();
});

test("selecting a node opens the Inspector and renaming it updates the canvas", async ({ page }) => {
  const errors = collectPageErrors(page);
  await openApp(page);
  await openStudio(page);
  await openResearchNodes(page);
  await page.getByRole("button", { name: /^Verifier/ }).first().click();
  const node = page.locator(".react-flow__node", { hasText: "Verifier" }).first();
  await node.click();
  const name = page.getByLabel("Node name");
  await expect(name).toBeVisible();
  await name.fill("Release gate");
  await expect(page.locator(".react-flow__node", { hasText: "Release gate" })).toBeVisible();
  expect(errors).toEqual([]);
});

test("a node can be deleted from the canvas with the keyboard", async ({ page }) => {
  const errors = collectPageErrors(page);
  await openApp(page);
  await openStudio(page);
  await openResearchNodes(page);
  await page.getByRole("button", { name: /^Python Kernel/ }).first().click();
  const node = page.locator(".react-flow__node", { hasText: "Python Kernel" }).first();
  await expect(node).toBeVisible();
  await node.click();
  await page.keyboard.press("Delete");
  await expect(page.locator(".react-flow__node", { hasText: "Python Kernel" })).toHaveCount(0);
  expect(errors).toEqual([]);
});

test("closing the last workflow leaves Studio with nothing loaded, and it can be reopened", async ({ page }) => {
  const errors = collectPageErrors(page);
  await openApp(page);
  await openStudio(page);
  const closeButtons = page.locator(".harness-tab-close");
  while (await closeButtons.count() > 0) {
    await closeButtons.first().click();
    const discard = page.getByRole("button", { name: /discard|don.t save/i });
    if (await discard.isVisible().catch(() => false)) await discard.click();
  }
  await expect(page.getByText("No workflow loaded")).toBeVisible();
  await expect(page.locator(".harness-save-btn")).toHaveCount(0);
  await expect(page.getByRole("button", { name: /step.* left|^Run$/i })).toHaveCount(0);
  await page.getByRole("button", { name: "New workflow" }).click();
  await expect(page.getByRole("dialog", { name: "New workflow" })).toBeVisible();
  expect(errors).toEqual([]);
});
